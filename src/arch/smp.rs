use crate::arch::cpu::CpuId;
use crate::interrupt::apic::{send_init_ipi, send_startup_ipi};
use crate::{interrupt, memory};
use crate::memory::frame_allocator::LOW_MEMORY_LIMIT;
use crate::time::{KernelDuration, stall, uptime};
use acpi::platform::{ProcessorInfo, ProcessorState};
use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{PageSize, PageTableFlags};

use super::cpu::{CpuLocal, current_cpu};

pub static ACTIVE_PROCESSORS_COUNTER: AtomicUsize = AtomicUsize::new(1);
static BSP_FINISH: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct ApCoreData {
    cpu_local: *mut CpuLocal,
    stack_top_ptr: u64,
    l4_table: u32,
    _padding: u32
}

static AP_ACK: AtomicBool = AtomicBool::new(false);

pub unsafe fn start(processor_info: &ProcessorInfo) {
    let code_frame = memory::allocate_frame_below(LOW_MEMORY_LIMIT).expect("Frame allocation failed");
    memory::identity_map_frame(code_frame, PageTableFlags::PRESENT | PageTableFlags::GLOBAL);
    let dest = (code_frame.start_address().as_u64() + memory::HHDM_START) as *mut u8;
    let copy_start = &raw const ap_init;
    let copy_end = &raw const ap_init_end;
    let copy_size = (copy_end as u64 - copy_start as u64) as usize;
    assert!(
        copy_size <= memory::FrameSize::SIZE as usize,
        "trampoline is greater than one page"
    );
    unsafe { core::ptr::copy_nonoverlapping(copy_start, dest, copy_size) };
    let ap_core_data =
        unsafe { &mut *((dest as usize + copy_size - size_of::<ApCoreData>()) as *mut ApCoreData) }
            as &mut ApCoreData;
    let cr3_value = Cr3::read_raw();
    debug_assert!(
        cr3_value.0.start_address().as_u64() < 0x1_0000_0000,
        "L4 page table frame above 4GB phys"
    );
    ap_core_data.l4_table = cr3_value.0.start_address().as_u64() as u32 | cr3_value.1 as u32;
    let mut started = 1;
    for core in processor_info
        .application_processors
        .iter()
        .filter(|p| matches!(p.state, ProcessorState::WaitingForSipi))
    {
        log::info!("Waking core with UID: {}", core.processor_uid);
        ap_core_data.cpu_local = Box::leak(Box::new(CpuLocal::new(core.processor_uid, CpuId(0))));
        let stack = memory::allocate(
            memory::bsp_stack_range().count() + 1,
            PageTableFlags::PRESENT
                | PageTableFlags::GLOBAL
                | PageTableFlags::NO_EXECUTE
                | PageTableFlags::WRITABLE,
        )
        .expect("Stack allocation failed");
        memory::unmap_page(stack.start);
        let stack_top_ptr = stack.end.start_address().as_u64();
        ap_core_data.stack_top_ptr = stack_top_ptr;
        let start_vector = (code_frame.start_address().as_u64() >> 12) as u8;
        AP_ACK.store(false, Ordering::Release);
        unsafe {
            send_init_ipi(core.local_apic_id);
            stall(KernelDuration::from_nanos(10_000_000));
            send_startup_ipi(start_vector, core.local_apic_id);
            stall(KernelDuration::from_nanos(1_000_000));
            send_startup_ipi(start_vector, core.local_apic_id);
        }
        let deadline = uptime() + KernelDuration::from_millis(100);
        loop {
            if AP_ACK.load(Ordering::Acquire) {
                started += 1;
                break;
            }
            if uptime() > deadline {
                unsafe { send_init_ipi(core.local_apic_id); }
                log::warn!("Core {} didn't start, parking it", core.processor_uid);
                break;
            }
            core::hint::spin_loop();
        }
    }
    BSP_FINISH.store(true, Ordering::Release);
    while ACTIVE_PROCESSORS_COUNTER.load(Ordering::Acquire) < started {
        core::hint::spin_loop();
    }
    log::info!("SMP: {} core(s) online", started);
}

#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn ap_start(cpu_local: *mut CpuLocal) -> ! {
    crate::interrupt::disable();
    AP_ACK.store(true, Ordering::Release);
    while !BSP_FINISH.load(Ordering::Acquire) {
        core::hint::spin_loop()
    }
    unsafe { (&mut *cpu_local).logical_id = super::cpu::CpuId(ACTIVE_PROCESSORS_COUNTER.fetch_add(1, Ordering::Relaxed)); }
    super::init_cpu(cpu_local);
    interrupt::init_local();
    crate::ap_main()
}

pub unsafe fn halt() {
    if let Some(ipi_sender) = current_cpu().ipi_sender.get() {
        unsafe { ipi_sender.kill_others(); }
    }
}

unsafe extern "C" {
    static ap_init: u8;
    static ap_init_end: u8;
}
