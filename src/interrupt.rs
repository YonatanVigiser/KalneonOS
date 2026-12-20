pub mod apic;
pub mod guard;

use core::future::poll_fn;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use core::task::{Context, Poll};

use acpi::platform::InterruptModel;
use alloc::sync::Arc;
use alloc::vec::Vec;
use futures_util::task::AtomicWaker;
use spin::Once;
use thiserror::Error;

use crate::arch::cpu::{CpuId, current_cpu};
use crate::common::mutex::interrupt_safe_mutex::InterruptSafeMutex;
use crate::time::KernelInstant;

static GLOBAL_INTERRUPT_CONTROLLER: Once<Arc<dyn GlobalInterruptController>> = Once::new();

pub fn init_global(interrupts_model: &InterruptModel) {
    GLOBAL_INTERRUPT_CONTROLLER.call_once(|| {
        match interrupts_model {
            InterruptModel::Apic(apic_info) => apic::init_global(apic_info.clone()),
            _ => panic!("Unsupported interrupts model"),
        }
    });
}

pub fn get_global() -> Arc<dyn GlobalInterruptController> {
    GLOBAL_INTERRUPT_CONTROLLER.get().expect("No GlobalInterruptController").clone()
}

pub fn init_local() {
    apic::init_local();
}

#[inline(always)]
pub fn enable() {
    x86_64::instructions::interrupts::enable();
}

#[inline(always)]
pub fn disable() {
    x86_64::instructions::interrupts::disable();
}

#[inline(always)]
pub fn set(enabled: bool) {
    if enabled {
        enable();
    } else {
        disable();
    }
}

#[inline(always)]
pub fn are_enabled() -> bool {
    x86_64::instructions::interrupts::are_enabled()
}

pub fn local_controller() -> &'static dyn LocalInterruptController {
    &**current_cpu().local_interrupt_controller.get().expect("LocalInterruptController not init")
}

pub fn dispatch_irq(source: LocalInterruptSource) {
    local_controller().enter_interrupt(source).expect("local interrupt controller handling failed");
}

pub trait IpiSender {
    unsafe fn kill_others(&self);
}

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalInterruptSource(pub u32);

#[derive(Debug, Default)]
pub struct InterruptSlot {
    count: AtomicUsize,
    consumers: InterruptSafeMutex<Vec<Arc<InterruptEvent>>>,
}

impl InterruptSlot {
    pub fn count(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }

    fn dispatch(&self) {
        self.count.fetch_add(1, Ordering::Relaxed);
        let consumers = self.consumers.lock();
        for event in consumers.iter() {
            event.signal();
        }
    }

    pub fn listen(self: &Arc<Self>) -> InterruptListener {
        let event = Arc::new(InterruptEvent::default());
        self.consumers.lock().push(Arc::clone(&event));
        InterruptListener {
            slot: Arc::clone(self),
            event,
            last_acked: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum LocalInterruptControllerError {
    #[error("invalid local interrupt source {0:?}")]
    InvalidLIS(LocalInterruptSource),
    #[error("no free local interrupt sources")]
    OutOfSources,
    #[error("local interrupt source is not allocated")]
    SourceNotAllocated,
    #[error("local interrupt source {0:?} is reserved")]
    SourceReserved(LocalInterruptSource),
    #[error("local interrupt source {0:?} is already in use")]
    AlreadyAllocated(LocalInterruptSource),
    #[error("this controller cannot mask local sources")]
    MaskingNotSupported,
}


#[derive(Debug, Default, Clone)]
pub enum InterruptSourceState {
    #[default]
    Free,
    Reserved(Arc<InterruptSlot>),
    Allocated(Arc<InterruptSlot>),
}

impl InterruptSourceState {
    pub fn slot(&self) -> Option<&Arc<InterruptSlot>> {
        match self {
            Self::Free => None,
            Self::Reserved(s) | Self::Allocated(s) => Some(s),
        }
    }
}

pub trait LocalInterruptController {
    fn allocate_local_source(
        &self,
    ) -> Result<(LocalInterruptSource, Arc<InterruptSlot>), LocalInterruptControllerError>;
    fn free_local_source(&self, source: LocalInterruptSource) -> Result<(), LocalInterruptControllerError>;
    fn reserve(&self, source: LocalInterruptSource) -> Result<Arc<InterruptSlot>, LocalInterruptControllerError>;
    fn slot(&self, source: LocalInterruptSource) -> Option<Arc<InterruptSlot>>;
    fn state(&self, source: LocalInterruptSource) -> InterruptSourceState;
    fn available_local_sources_count(&self) -> usize;
    fn enter_interrupt(
        &self,
        source: LocalInterruptSource,
    ) -> Result<(), LocalInterruptControllerError>;
    fn enter_spurious_interrupt(&self);
    fn set_timer_deadline(&self, deadline: Option<KernelInstant>);
    fn mask(&self, source: LocalInterruptSource) -> Result<(), LocalInterruptControllerError>;
    fn unmask(&self, source: LocalInterruptSource) -> Result<(), LocalInterruptControllerError>;
    fn timer_slot(&self) -> Arc<InterruptSlot>;
    fn can_mask(&self, source: LocalInterruptSource) -> bool;
    fn interrupts_count(&self) -> usize;
    fn spurious_interrupts_count(&self) -> usize;
    fn cpu_id(&self) -> CpuId;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalInterruptTarget {
    pub cpu_id: CpuId,
    pub local_source: LocalInterruptSource,
}

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GlobalInterruptSource(pub u32);

#[derive(Debug, Default)]
struct InterruptEvent {
    seq: AtomicU32,
    waker: AtomicWaker,
}

pub struct InterruptListener {
    slot: Arc<InterruptSlot>,
    event: Arc<InterruptEvent>,
    last_acked: u32,
}

impl InterruptEvent {
    fn signal(&self) {
        self.seq.fetch_add(1, Ordering::Release);
        self.waker.wake();
    }
}

impl InterruptListener {
    pub fn slot(&self) -> &Arc<InterruptSlot> {
        &self.slot
    }

    pub fn poll_wait(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let current = self.event.seq.load(Ordering::Acquire);
        if current != self.last_acked {
            self.last_acked = current;
            Poll::Ready(())
        } else {
            self.event.waker.register(cx.waker());
            let current = self.event.seq.load(Ordering::Acquire);
            if current != self.last_acked {
                self.last_acked = current;
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }
    }

    pub async fn wait(&mut self) {
        poll_fn(|cx| self.poll_wait(cx)).await
    }

    pub async fn wait_until<T>(&mut self, mut f: impl FnMut() -> Option<T>) -> T {
        loop {
            if let Some(v) = f() {
                return v;
            }
            self.wait().await;
        }
    }
}

impl Drop for InterruptListener {
    fn drop(&mut self) {
        let mut consumers = self.slot.consumers.lock();
        if let Some(i) = consumers.iter().position(|e| Arc::ptr_eq(e, &self.event)) {
            consumers.swap_remove(i);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum GlobalInterruptControllerError {
    #[error("invalid global source: {0:?}")]
    InvalidGIS(GlobalInterruptSource),
    #[error("no local interrupt controllers registered")]
    NoLocalInterruptControllers,
    #[error("local controller: {0}")]
    LocalInterruptControllerError(#[from] LocalInterruptControllerError),
    #[error("no local interrupt controller has a free source")]
    OutOfLocalSources,
    #[error("global interrupt source {0:?} is non-maskable")]
    NonMaskableInterrupt(GlobalInterruptSource),
    #[error("already routed to cpu {:?} source {:?}", .0.cpu_id, .0.local_source)]
    AlreadyRouted(LocalInterruptTarget),
    #[error("global interrupt source {0:?} is not routed")]
    NotRouted(GlobalInterruptSource),
    #[error("no local interrupt controller for the following {0:?}")]
    UnknownTarget(CpuId),
}

pub trait GlobalInterruptController: Send + Sync {
    fn allocate_target(
        &self,
    ) -> Result<(LocalInterruptTarget, Arc<InterruptSlot>), GlobalInterruptControllerError>;
    /// Routes `source` to `target`.
    ///
    /// The line is left **masked**
    ///
    /// Fails with [`NonMaskableInterrupt`] if the platform has configured
    /// this source as an NMI.
    fn route(
        &self,
        source: GlobalInterruptSource,
        target: LocalInterruptTarget,
    ) -> Result<(), GlobalInterruptControllerError>;
    fn unroute(&self, source: GlobalInterruptSource) -> Result<(), GlobalInterruptControllerError>;
    fn mask(&self, source: GlobalInterruptSource) -> Result<(), GlobalInterruptControllerError>;
    fn unmask(&self, source: GlobalInterruptSource) -> Result<(), GlobalInterruptControllerError>;
    fn routed_lines(&self) -> Vec<GlobalInterruptSource>;
    fn interrupt_target(&self, gis: GlobalInterruptSource) -> Option<LocalInterruptTarget>;
    fn interrupt_count(&self, gis: GlobalInterruptSource) -> Option<usize>;
    fn total_interrupt_count(&self) -> usize;
}
