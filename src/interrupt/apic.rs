use acpi::platform::interrupt::{Apic, InterruptSourceOverride, IoApic as IoApicInfo};
use acpi::sdt::madt::{Polarity, TriggerMode};
use alloc::collections::btree_map::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};
use pic8259::ChainedPics;
use spin::Once;
use x2apic::ioapic::{IoApic, IrqFlags, IrqMode, RedirectionTableEntry};
use x2apic::lapic::{LocalApic, LocalApicBuilder, TimerDivide, TimerMode};
use x86_64::structures::paging::PageSize;

use crate::arch::cpu::{CpuId, current_cpu};
use crate::arch::idt::vectors::SYSCALL_VECTOR;
use crate::common::mutex::debug_mutex::Mutex;
use crate::common::mutex::interrupt_safe_mutex::InterruptSafeMutex;
use crate::memory::FrameSize;
use crate::time::{KernelInstant, uptime};
use crate::{memory::map_mmio_ptr, time::KernelDuration};

use super::{
    GlobalInterruptController, GlobalInterruptControllerError, GlobalInterruptSource,
    LocalInterruptController, LocalInterruptControllerError, LocalInterruptSource, LocalInterruptTarget,
    InterruptSlot, InterruptSourceState, IpiSender,
};

pub const IRQ_BASE: u8 = 0x30;
pub const TIMER_IRQ_VECTOR: u8 = 0x30;
pub const SPURIOUS_VECTOR: u8 = 0xFF;
pub const CONTROLLER_ERROR_VECTOR: u8 = 0xFE;

const LAPIC_MMIO_SIZE: usize = 0x1000;

static LAPIC_PTR: AtomicUsize = AtomicUsize::new(0);

struct IoApicEntry {
    info: IoApicInfo,
    io_apic: IoApic,
    max_entry: u8,
}

struct ChainedIoApics {
    io_apics: Vec<IoApicEntry>,
    iso: Vec<InterruptSourceOverride>,
}

static IOAPIC_DEV: Once<Arc<IoApicDevice>> = Once::new();

struct IoApicDevice {
    device: Mutex<ChainedIoApics>,
    local_interrupt_controllers: Mutex<Vec<Arc<LocalApicDevice>>>,
    bindings: Mutex<BTreeMap<GlobalInterruptSource, LocalInterruptTarget>>,
}

impl ChainedIoApics {
    fn new(info: Apic) -> Self {
        let mut io_apics = Vec::new();
        for io_apic_info in info.io_apics {
            let mmio_addr = map_mmio_ptr(io_apic_info.address as usize, FrameSize::SIZE as usize)
                .expect("MMIO mapping failed") as u64;
            let mut io_apic = unsafe { IoApic::new(mmio_addr) };
            let max_entry = unsafe { io_apic.max_table_entry() };
            for irq in 0..=max_entry {
                let mut entry = RedirectionTableEntry::default();
                entry.set_mode(IrqMode::Fixed);
                entry.set_flags(IrqFlags::MASKED);
                unsafe {
                    io_apic.set_table_entry(irq, entry);
                }
            }
            io_apics.push(IoApicEntry {
                info: io_apic_info,
                io_apic,
                max_entry,
            });
        }
        let mut chained_io_apics = Self {
            io_apics,
            iso: info.interrupt_source_overrides,
        };
        for nmi_source in info.nmi_sources {
            let io_apic_entry = chained_io_apics
                .get_ioapic_entry(nmi_source.global_system_interrupt)
                .expect("IOAPIC with corresponding GSI number doesn't exist");
            let irq = Self::irq_from_gsi(nmi_source.global_system_interrupt, &io_apic_entry.info);
            let mut entry = unsafe { io_apic_entry.io_apic.table_entry(irq) };
            entry.set_mode(IrqMode::NonMaskable);
            let flags = flags_from(nmi_source.polarity, nmi_source.trigger_mode);
            entry.set_flags(flags);
            unsafe {
                io_apic_entry.io_apic.set_table_entry(irq, entry);
            }
        }
        chained_io_apics
    }

    fn get_ioapic_entry(&mut self, gsi: u32) -> Option<&mut IoApicEntry> {
        self.io_apics.iter_mut().find(|e| {
            let base = e.info.global_system_interrupt_base;
            gsi >= base && gsi <= base + e.max_entry as u32
        })
    }

    fn set_irq(&mut self, gsi: u32, vector: u8, dest: u8, flags: IrqFlags) {
        let io_apic_entry = self
            .get_ioapic_entry(gsi)
            .expect("IOAPIC with corresponding GSI number doesn't exist");
        let mut entry = RedirectionTableEntry::default();
        entry.set_mode(IrqMode::Fixed);
        entry.set_vector(vector);
        entry.set_dest(dest);
        entry.set_flags(flags | IrqFlags::MASKED);
        unsafe {
            io_apic_entry.io_apic.set_table_entry(
                Self::irq_from_gsi(gsi, &io_apic_entry.info),
                entry,
            );
        }
    }

    fn clear_irq(&mut self, gsi: u32) {
        let io_apic_entry = self
            .get_ioapic_entry(gsi)
            .expect("IOAPIC with corresponding GSI number doesn't exist");
        let mut entry = RedirectionTableEntry::default();
        entry.set_flags(IrqFlags::MASKED);
        unsafe {
            io_apic_entry.io_apic.set_table_entry(
                Self::irq_from_gsi(gsi, &io_apic_entry.info),
                entry,
            );
        }
    }

    fn set_masked(&mut self, gsi: u32, masked: bool) {
        let io_apic_entry = self
            .get_ioapic_entry(gsi)
            .expect("IOAPIC with corresponding GSI number doesn't exist");
        unsafe {
            if masked {
                io_apic_entry.io_apic.disable_irq(Self::irq_from_gsi(gsi, &io_apic_entry.info));
            } else {
                io_apic_entry.io_apic.enable_irq(Self::irq_from_gsi(gsi, &io_apic_entry.info));
            }
        }
    }

    fn has_gsi(&self, gsi: u32) -> bool {
        self.io_apics.iter().any(|e| {
            let base = e.info.global_system_interrupt_base;
            gsi >= base && gsi <= base + e.max_entry as u32
        })
    }

    fn flags_for_gsi(&self, gsi: u32) -> IrqFlags {
        match self.iso.iter().find(|o| o.global_system_interrupt == gsi) {
            Some(o) => flags_from(o.polarity, o.trigger_mode),
            None => IrqFlags::empty(),
        }
    }

    fn can_mask(&mut self, gsi: u32) -> bool {
        let io_apic_entry = self
            .get_ioapic_entry(gsi)
            .expect("IOAPIC with corresponding GSI number doesn't exist");
        !matches!(unsafe { io_apic_entry.io_apic.table_entry(Self::irq_from_gsi(gsi, &io_apic_entry.info)) }.mode(), IrqMode::NonMaskable)
    }

    fn irq_from_gsi(gsi: u32, ioapic_info: &IoApicInfo) -> u8 {
        (gsi - ioapic_info.global_system_interrupt_base) as u8
    }
}

impl IoApicDevice {
    fn select_local_interrupt_controller(
        &self,
    ) -> Result<Arc<LocalApicDevice>, GlobalInterruptControllerError> {
        let lics = self.local_interrupt_controllers.lock();
        if lics.is_empty() {
            return Err(GlobalInterruptControllerError::NoLocalInterruptControllers);
        }
        lics.iter()
            .filter(|lic| lic.available_local_sources_count() > 0)
            .max_by_key(|lic| lic.available_local_sources_count())
            .cloned()
            .ok_or(GlobalInterruptControllerError::OutOfLocalSources)
    }

    fn find_routing(
        &self,
        source: GlobalInterruptSource,
    ) -> Option<(Arc<LocalApicDevice>, LocalInterruptSource)> {
        let lock = self.bindings.lock();
        let target = lock.get(&source)?;
        self.local_interrupt_controllers
            .lock()
            .iter()
            .find(|lic| lic.cpu_id() == target.cpu_id)
            .map(|lic| (lic.clone(), target.local_source))
    }
}

impl GlobalInterruptController for IoApicDevice {
    fn allocate_target(
        &self,
    ) -> Result<(LocalInterruptTarget, Arc<InterruptSlot>), GlobalInterruptControllerError> {
        let local_interrupt_controller = self.select_local_interrupt_controller()?;
        let (local_source, slot) = local_interrupt_controller
            .allocate_local_source()
            .map_err(|err| GlobalInterruptControllerError::LocalInterruptControllerError(err))?;
        Ok((
            LocalInterruptTarget {
                cpu_id: local_interrupt_controller.cpu_id,
                local_source,
            },
            slot,
        ))
    }

    fn route(
        &self,
        source: GlobalInterruptSource,
        target: LocalInterruptTarget,
    ) -> Result<(), GlobalInterruptControllerError> {
        let mut bindings = self.bindings.lock();
        let mut device = self.device.lock();

        if let Some(routed_target) = bindings.get(&source) {
            return Err(GlobalInterruptControllerError::AlreadyRouted(
                *routed_target,
            ));
        };
        if !device.has_gsi(source.0) {
            return Err(GlobalInterruptControllerError::InvalidGIS(source));
        }

        if !device.can_mask(source.0) {
            return Err(GlobalInterruptControllerError::NonMaskableInterrupt(source));
        }

        let flags = device.flags_for_gsi(source.0);
        let target_id = self.local_interrupt_controllers.lock().iter().find(|lapic| lapic.cpu_id == target.cpu_id).map(|lapic| lapic.id).ok_or(GlobalInterruptControllerError::UnknownTarget(target.cpu_id))?;
        device.set_irq(
            source.0,
            target.local_source.0 as u8,
            target_id as u8,
            flags,
        );

        bindings.insert(source, target);
        Ok(())
    }

    fn unroute(&self, source: GlobalInterruptSource) -> Result<(), GlobalInterruptControllerError> {
        let mut bindings = self.bindings.lock();
        let mut device = self.device.lock();
        if !device.has_gsi(source.0) { return Err(GlobalInterruptControllerError::InvalidGIS(source)) }
        let target = *bindings.get(&source).ok_or(GlobalInterruptControllerError::NotRouted(source))?;
        let lic = self.local_interrupt_controllers.lock().iter()
            .find(|lic| lic.cpu_id == target.cpu_id).cloned()
            .ok_or(GlobalInterruptControllerError::UnknownTarget(target.cpu_id))?;
        device.clear_irq(source.0);
        lic.free_local_source(target.local_source)?;
        bindings.remove(&source);
        Ok(())
    }

    fn interrupt_target(&self, source: GlobalInterruptSource) -> Option<LocalInterruptTarget> {
        self.bindings.lock().get(&source).copied()
    }

    fn mask(&self, source: GlobalInterruptSource) -> Result<(), GlobalInterruptControllerError> {
        let mut device = self.device.lock();
        if !device.has_gsi(source.0) {
            return Err(GlobalInterruptControllerError::InvalidGIS(source));
        }
        if !device.can_mask(source.0) {
            return Err(GlobalInterruptControllerError::NonMaskableInterrupt(source))
        }
        device.set_masked(source.0, true);
        Ok(())
    }

    fn unmask(&self, source: GlobalInterruptSource) -> Result<(), GlobalInterruptControllerError> {
        let mut device = self.device.lock();
        if !device.has_gsi(source.0) {
            return Err(GlobalInterruptControllerError::InvalidGIS(source));
        }
        if !device.can_mask(source.0) {
            return Err(GlobalInterruptControllerError::NonMaskableInterrupt(source))
        }
        device.set_masked(source.0, false);
        Ok(())
    }

    fn routed_lines(&self) -> Vec<GlobalInterruptSource> {
        self.bindings
            .lock()
            .keys()
            .copied()
            .collect::<Vec<GlobalInterruptSource>>()
    }

    fn interrupt_count(&self, source: GlobalInterruptSource) -> Option<usize> {
        debug_assert!(
            self.device.lock().has_gsi(source.0),
            "GlobalInterruptController interrupt_count() was called with an invalid GIS!"
        );
        let (lic, local_source) = self.find_routing(source)?;
        Some(lic.slot(local_source)?.count())
    }

    fn total_interrupt_count(&self) -> usize {
        let guard = self.local_interrupt_controllers.lock();
        let mut sum = 0;
        for lic in &*guard {
            sum += lic.interrupts_count();
        }
        sum
    }
}

pub fn init_global(info: Apic) -> Arc<dyn GlobalInterruptController> {
    disable_pic();
    let lapic_ptr =
        map_mmio_ptr(info.local_apic_address as usize, LAPIC_MMIO_SIZE).expect("MMIO map failed");
    LAPIC_PTR.store(lapic_ptr, Ordering::Release);
    ISO.call_once(|| info.interrupt_source_overrides.clone());
    let io_apic_dev = IoApicDevice {
        device: Mutex::new(ChainedIoApics::new(info)),
        local_interrupt_controllers: Mutex::new(Vec::new()),
        bindings: Mutex::new(BTreeMap::new()),
    };
    let dev = Arc::new(io_apic_dev);
    IOAPIC_DEV.call_once(|| dev.clone());
    dev
}

const CALIBRATION_DURATION: KernelDuration = KernelDuration::from_millis(10);

pub fn init_local() {
    let lapic_ptr = LAPIC_PTR.load(Ordering::Acquire);
    let mut lapic = LocalApicBuilder::new()
        .set_xapic_base(lapic_ptr as u64)
        .spurious_vector(SPURIOUS_VECTOR as usize)
        .error_vector(CONTROLLER_ERROR_VECTOR as usize)
        .timer_vector(TIMER_IRQ_VECTOR as usize)
        .timer_mode(TimerMode::OneShot)
        .timer_divide(TimerDivide::Div16)
        .timer_initial(0)
        .build()
        .expect("Local APIC build failed");
    unsafe {
        lapic.enable();
    }
    let lapic_dev = Arc::new(LocalApicDevice::new(lapic));
    let _ = BSP_LAPIC.call_once(|| lapic_dev.clone());
    let lapic_already_set = current_cpu().local_interrupt_controller.set(lapic_dev.clone()).is_err();
    debug_assert!(!lapic_already_set, "LAPIC device already set for: {}", current_cpu().logical_id);
    let lapic_already_set = current_cpu().ipi_sender.set(lapic_dev.clone()).is_err();
    debug_assert!(!lapic_already_set, "IPI sender device already set for: {}", current_cpu().logical_id);
    IOAPIC_DEV.get().expect("No IOAPIC").local_interrupt_controllers.lock().push(lapic_dev);
}

const VECTOR_COUNT: usize = 256;

use core::cell::UnsafeCell;
use crate::interrupt::guard::InterruptGuard;

pub struct PerCoreLapic {
    lapic: UnsafeCell<LocalApic>,
    owner: CpuId,
}

unsafe impl Send for PerCoreLapic {}
unsafe impl Sync for PerCoreLapic {}

impl PerCoreLapic {
    fn new(lapic: LocalApic, owner: CpuId) -> Self {
        Self { lapic: UnsafeCell::new(lapic), owner }
    }

    fn with<R>(&self, f: impl FnOnce(&mut LocalApic) -> R) -> R {
        assert_eq!(current_cpu().logical_id, self.owner, "LAPIC touched from wrong core");
        let _guard = InterruptGuard::new();
        f(unsafe { &mut *self.lapic.get() })
    }

    unsafe fn force(&self) -> &mut LocalApic {
        unsafe { &mut *self.lapic.get() }
    }
}

pub struct LocalApicDevice {
    lapic: PerCoreLapic,
    slots: InterruptSafeMutex<[InterruptSourceState; VECTOR_COUNT]>,
    cpu_id: CpuId,
    id: u32,
    timer_calibration_ticks: u64,
    interrupt_count: AtomicUsize,
    spurious_count: AtomicUsize,
}

impl LocalApicDevice {
    fn new(mut lapic: LocalApic) -> Self {
        let timer_calibration_ticks = init_lapic_timer(&mut lapic);
        let id = unsafe { lapic.id() };
        let dev = Self {
            lapic: PerCoreLapic::new(lapic, current_cpu().logical_id),
            slots: InterruptSafeMutex::new([const { InterruptSourceState::Free }; VECTOR_COUNT]),
            cpu_id: current_cpu().logical_id,
            id,
            timer_calibration_ticks,
            interrupt_count: AtomicUsize::new(0),
            spurious_count: AtomicUsize::new(0),
        };
        for i in 0..IRQ_BASE {
            dev.reserve(LocalInterruptSource(i as u32)).unwrap();
        }
        for reserved_vector in [TIMER_IRQ_VECTOR, SPURIOUS_VECTOR, CONTROLLER_ERROR_VECTOR, SYSCALL_VECTOR] {
            dev.reserve(LocalInterruptSource(reserved_vector as u32)).unwrap();
        }
        dev
    }
}

impl LocalInterruptController for LocalApicDevice {
    fn reserve(&self, source: LocalInterruptSource) -> Result<Arc<InterruptSlot>, LocalInterruptControllerError> {
        let slot = Arc::new(InterruptSlot::default());
        let mut slots = self.slots.lock();
        let entry = slots
            .get_mut(source.0 as usize)
            .ok_or(LocalInterruptControllerError::InvalidLIS(source))?;
        match entry {
            InterruptSourceState::Free => {
                *entry = InterruptSourceState::Reserved(Arc::clone(&slot));
                Ok(slot)
            }
            _ => Err(LocalInterruptControllerError::AlreadyAllocated(source)),
        }
    }

    fn allocate_local_source(
        &self,
    ) -> Result<(LocalInterruptSource, Arc<InterruptSlot>), LocalInterruptControllerError> {
        let slot = Arc::new(InterruptSlot::default());
        let mut slots = self.slots.lock();
        let index = slots.iter()
            .position(|s| matches!(s, InterruptSourceState::Free))
            .ok_or(LocalInterruptControllerError::OutOfSources)?;
        slots[index] = InterruptSourceState::Allocated(Arc::clone(&slot));
        Ok((LocalInterruptSource(index as u32), slot))
    }

    fn free_local_source(&self, source: LocalInterruptSource) -> Result<(), LocalInterruptControllerError> {
        let mut slots = self.slots.lock();
        let entry = slots
            .get_mut(source.0 as usize)
            .ok_or(LocalInterruptControllerError::InvalidLIS(source))?;
        match entry {
            InterruptSourceState::Allocated(_) => {
                *entry = InterruptSourceState::Free;
                Ok(())
            },
            InterruptSourceState::Reserved(_) => Err(LocalInterruptControllerError::SourceReserved(source)),
            InterruptSourceState::Free => Err(LocalInterruptControllerError::SourceNotAllocated)
        }
    }

    fn available_local_sources_count(&self) -> usize {
        self.slots.lock().iter().filter(|slot_state| matches!(slot_state, InterruptSourceState::Free)).count()
    }

    fn enter_interrupt(
        &self,
        source: LocalInterruptSource,
    ) -> Result<(), LocalInterruptControllerError> {
        self.interrupt_count.fetch_add(1, Ordering::Relaxed);

        let slot = self.slots.lock()
            .get(source.0 as usize)
            .and_then(|s| s.slot().cloned());

        let result = match slot {
            Some(slot) => { slot.dispatch(); Ok(()) }
            None => Err(LocalInterruptControllerError::SourceNotAllocated),
        };

        self.lapic.with(|lapic| unsafe { lapic.end_of_interrupt() });
        result
    }

    fn set_timer_deadline(&self, deadline: Option<KernelInstant>) {
        let ticks = deadline.map_or(0, |deadline| {
            let remaining = deadline.checked_duration_since(uptime()).map_or(0, |d| d.as_nanos());
            remaining
                .saturating_mul(self.timer_calibration_ticks)
                .div_ceil(CALIBRATION_DURATION.as_nanos())
                .clamp(1, u32::MAX as u64) as u32
        });
        self.lapic.with(|lapic| unsafe { lapic.set_timer_initial(ticks) });
    }

    fn enter_spurious_interrupt(&self) {
        self.spurious_count.fetch_add(1, Ordering::Relaxed);
    }

    fn spurious_interrupts_count(&self) -> usize {
        self.spurious_count.load(Ordering::Relaxed)
    }

    fn can_mask(&self, _source: LocalInterruptSource) -> bool {
        false
    }

    fn mask(&self, _source: LocalInterruptSource) -> Result<(), LocalInterruptControllerError> {
        Err(LocalInterruptControllerError::MaskingNotSupported)
    }

    fn unmask(&self, _source: LocalInterruptSource) -> Result<(), LocalInterruptControllerError> {
        Err(LocalInterruptControllerError::MaskingNotSupported)
    }

    fn timer_slot(&self) -> Arc<InterruptSlot> {
        self.slot(LocalInterruptSource(TIMER_IRQ_VECTOR.into())).unwrap()
    }

    fn interrupts_count(&self) -> usize {
        self.interrupt_count.load(Ordering::Relaxed)
    }

    fn state(&self, source: LocalInterruptSource) -> InterruptSourceState {
        self.slots.lock().get(source.0 as usize).cloned().unwrap_or_default()
    }

    fn slot(&self, source: LocalInterruptSource) -> Option<Arc<InterruptSlot>> {
        self.state(source).slot().cloned()
    }

    fn cpu_id(&self) -> CpuId {
        self.cpu_id
    }
}

impl IpiSender for LocalApicDevice {
    unsafe fn kill_others(&self) {
        // Bypass lapic lock
        unsafe { self.lapic.force().send_nmi_all(x2apic::lapic::IpiAllShorthand::AllExcludingSelf); }
    }
}

fn init_lapic_timer(lapic: &mut LocalApic) -> u64 {
    const CALIBRATION_ITERATION_COUNT: u32 = 3;
    let mut ticks_sum = 0;
    let mut elapsed_nanos = 0;
    unsafe {
        lapic.set_timer_divide(TimerDivide::Div1);
        lapic.enable_timer();
    }
    for _ in 0..CALIBRATION_ITERATION_COUNT {
        let start = uptime();
        unsafe {
            lapic.set_timer_initial(u32::MAX);
        }
        crate::time::stall(CALIBRATION_DURATION);
        ticks_sum += (u32::MAX - unsafe { lapic.timer_current() }) as u64;
        elapsed_nanos += (uptime() - start).as_nanos();
    }
    unsafe {
        lapic.set_timer_initial(0);
    }
    ticks_sum * CALIBRATION_DURATION.as_nanos() / elapsed_nanos
}

fn disable_pic() {
    let mut pic = unsafe { ChainedPics::new(0x20, 0x28) };
    unsafe {
        pic.initialize();
        pic.disable();
    }
}

fn flags_from(polarity: Polarity, trigger_mode: TriggerMode) -> IrqFlags {
    let mut flags = IrqFlags::empty();
    if let Polarity::ActiveLow = polarity {
        flags |= IrqFlags::LOW_ACTIVE
    }
    if let TriggerMode::Level = trigger_mode {
        flags |= IrqFlags::LEVEL_TRIGGERED
    }
    flags
}

static ISO: Once<Vec<InterruptSourceOverride>> = Once::new();

pub fn isa_irq_to_gsi(isa_irq: u8) -> GlobalInterruptSource {
    ISO.get().expect("No ISO Vec registered").iter().find(|iso| iso.isa_source == isa_irq).map(|iso| GlobalInterruptSource(iso.global_system_interrupt)).unwrap_or(GlobalInterruptSource(isa_irq as u32))
}

static BSP_LAPIC: Once<Arc<LocalApicDevice>> = Once::new();

pub unsafe fn send_init_ipi(apic_id: u32) {
    let lapic = BSP_LAPIC.get().expect("BSP LAPIC not registered");
    unsafe { lapic.lapic.with(|lapic| lapic.send_init_ipi(apic_id) )};
}

pub unsafe fn send_startup_ipi(vector: u8, apic_id: u32) {
    let lapic = BSP_LAPIC.get().expect("BSP LAPIC not registered");
    unsafe { lapic.lapic.with(|lapic| lapic.send_sipi(vector, apic_id) )};
}

