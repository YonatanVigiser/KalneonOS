use core::cell::{Cell, OnceCell, RefCell, UnsafeCell};
use core::cmp::Reverse;
use core::fmt::Display;

use alloc::collections::binary_heap::BinaryHeap;
use alloc::sync::Arc;
use x86_64::structures::gdt::GlobalDescriptorTable;
use x86_64::structures::tss::TaskStateSegment;
use x86_64::{VirtAddr, registers::model_specific::GsBase};
use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags, Efer, EferFlags};
use x86_64::registers::model_specific::{LStar, Msr, SFMask, Star};
use x86_64::registers::rflags::RFlags;

use crate::interrupt::{IpiSender, LocalInterruptController};
use crate::memory::paging::{MSR_PAT_ENTRY, PAT_VALUE};
use crate::task::TaskId;
use crate::time::timer::Timer;

use super::context::syscall_entry;
use super::gdt::{KERNEL_CODE_SELECTOR, KERNEL_DATA_SELECTOR, USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use super::trap::TrapFrame;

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
    pub timers: RefCell<BinaryHeap<Reverse<Timer>>>,
    pub kernel_stack_top: Cell<usize>,
    pub user_frame: Cell<*mut TrapFrame>,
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
            timers: RefCell::new(BinaryHeap::new()),
            kernel_stack_top: Cell::new(0),
            user_frame: Cell::new(core::ptr::null_mut()),
            current_task_id: Cell::new(None),
            gdt: UnsafeCell::new(GlobalDescriptorTable::new()),
            tss: UnsafeCell::new(TaskStateSegment::new()),
        }
    }
}

pub(super) static mut BSP_CPU_LOCAL: CpuLocal = CpuLocal::new(0, CpuId(0));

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

/// Configure CPU flags
pub(super) unsafe fn init() {
    unsafe { 
        Cr0::write(Cr0Flags::PROTECTED_MODE_ENABLE | Cr0Flags::EMULATE_COPROCESSOR | Cr0Flags::EXTENSION_TYPE
            | Cr0Flags::NUMERIC_ERROR | Cr0Flags::WRITE_PROTECT | Cr0Flags::PAGING);
        Cr4::write(Cr4Flags::PHYSICAL_ADDRESS_EXTENSION | Cr4Flags::MACHINE_CHECK_EXCEPTION | Cr4Flags::PAGE_GLOBAL);
        Efer::write(EferFlags::SYSTEM_CALL_EXTENSIONS | EferFlags::LONG_MODE_ENABLE
            | EferFlags::LONG_MODE_ACTIVE | EferFlags::NO_EXECUTE_ENABLE);
        Msr::new(MSR_PAT_ENTRY).write(PAT_VALUE);
        LStar::write(VirtAddr::from_ptr(syscall_entry as *const ()));
        Star::write(USER_CODE_SELECTOR, USER_DATA_SELECTOR, KERNEL_CODE_SELECTOR, KERNEL_DATA_SELECTOR).unwrap();
        SFMask::write(RFlags::INTERRUPT_FLAG | RFlags::DIRECTION_FLAG | RFlags::TRAP_FLAG | RFlags::ALIGNMENT_CHECK | RFlags::NESTED_TASK);
    }
}
