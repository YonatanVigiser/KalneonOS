use core::cell::{Cell, OnceCell, UnsafeCell};
use core::fmt::Display;

use alloc::sync::Arc;
use x86_64::structures::gdt::GlobalDescriptorTable;
use x86_64::structures::tss::TaskStateSegment;
use x86_64::{VirtAddr, registers::model_specific::GsBase};

use crate::interrupt::{IpiSender, LocalInterruptController};
use crate::task::TaskId;
use crate::task::scheduler::context::CpuContext;

#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CpuId(pub usize);

impl Display for CpuId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "CPUID-{}", self.0)
    }
}

#[repr(C)]
pub struct CpuLocal {
    self_ptr: *const CpuLocal,
    pub logical_id: CpuId,
    pub processor_uid: u32,
    pub local_interrupt_controller: OnceCell<Arc<dyn LocalInterruptController>>,
    pub ipi_sender: OnceCell<Arc<dyn IpiSender>>,
    pub kernel_stack_top: Cell<usize>,
    pub user_context: Cell<*mut CpuContext>,
    pub current_task_id: Cell<Option<TaskId>>,
    pub(super) gdt: UnsafeCell<GlobalDescriptorTable>,
    pub tss: UnsafeCell<TaskStateSegment>,
}

impl CpuLocal {
    pub const fn new(processor_uid: u32, logical_id: CpuId) -> Self {
        Self {
            self_ptr: core::ptr::null_mut(),
            logical_id,
            processor_uid,
            local_interrupt_controller: OnceCell::new(),
            ipi_sender: OnceCell::new(),
            kernel_stack_top: Cell::new(0),
            current_task_id: Cell::new(None),
            gdt: UnsafeCell::new(GlobalDescriptorTable::new()),
            tss: UnsafeCell::new(TaskStateSegment::new()),
            user_context: Cell::new(core::ptr::null_mut()),
        }
    }
}

pub static mut BSP_CPU_LOCAL: CpuLocal = CpuLocal::new(0, CpuId(0));

pub(super) unsafe fn install(local: *mut CpuLocal) {
    unsafe { (*local).self_ptr = local; }
    GsBase::write(VirtAddr::new(local as u64));
}

#[inline(always)]
pub fn current_cpu() -> &'static CpuLocal {
    let ptr: *const CpuLocal;
    unsafe {
        core::arch::asm!(
            "mov {}, gs:0",
            out(reg) ptr,
            options(nostack, preserves_flags, readonly)
        );
        &*ptr
    }
}
