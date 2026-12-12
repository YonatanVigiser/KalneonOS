use x86_64::registers::control::Cr2;

use crate::interrupt::{self, LocalInterruptSource};
use crate::arch::idt::vectors::{BREAKPOINT_EXCEPTION_VECTOR, PAGE_FAULT_VECTOR};

use super::idt::vectors::{EXCEPTION_VECTORS_RANGE, SYSCALL_VECTOR};

#[repr(C)]
#[derive(Debug, Clone, Default)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl TrapFrame {
    pub fn from_user(&self) -> bool {
        self.cs & 3 == 3
    }
}

pub extern "C" fn trap(frame: &mut TrapFrame) {
    match frame.vector as u8 {
        v if EXCEPTION_VECTORS_RANGE.contains(&v) => exception(frame),
        SYSCALL_VECTOR => system_call(frame),
        irq_vector => interrupt::dispatch_irq(LocalInterruptSource(irq_vector.into())),
    }
}

fn system_call(frame: &TrapFrame) {
    if !frame.from_user() {
        panic!("System call called from kernel context!\n{:#x?}", frame);
    }
    // Handled by the process once enter_user returns.
}

fn exception(frame: &TrapFrame) {
    if frame.from_user() {
        return; // reported to the process through UserExit
    }
    match frame.vector as u8 {
        BREAKPOINT_EXCEPTION_VECTOR => log::info!("Breakpoint: {:#x?}", frame),
        PAGE_FAULT_VECTOR => panic!("Page Fault: {:#x?}", frame),
        vector => panic!("Exception {} (error code {:#x}, cr2 {:?})\n{:#x?}", vector, frame.error_code, Cr2::read(), frame),
    }
}
