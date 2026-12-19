use lazy_static::lazy_static;
use x86_64::registers::model_specific::GsBase;
use x86_64::registers::segmentation::GS;
use x86_64::{PrivilegeLevel, VirtAddr};
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::structures::idt::{Entry, HandlerFunc, InterruptDescriptorTable, InterruptStackFrame};

use crate::arch::gdt::ist_stacks::{DOUBLE_FAULT_IST_INDEX, MACHINE_CHECK_IST_INDEX, NMI_IST_INDEX};

use self::vectors::SYSCALL_VECTOR;

lazy_static! {
    static ref IDT: InterruptDescriptorTable = {
        let mut idt = InterruptDescriptorTable::new();
        let stubs = unsafe { &vector_stubs };
        for (entry, stub) in entries_mut(&mut idt).iter_mut().zip(stubs) {
            unsafe { entry.set_handler_addr(VirtAddr::from_ptr(stub)); }
        }
        unsafe { idt[SYSCALL_VECTOR].set_handler_addr(VirtAddr::from_ptr(&stubs[SYSCALL_VECTOR as usize]))
                .set_privilege_level(PrivilegeLevel::Ring3); }
        unsafe {
            idt.double_fault.set_handler_fn(double_fault_handler).set_stack_index(DOUBLE_FAULT_IST_INDEX);
            idt.non_maskable_interrupt.set_handler_fn(non_maskable_handler).set_stack_index(NMI_IST_INDEX);
            idt.machine_check.set_handler_fn(machine_check_handler).set_stack_index(MACHINE_CHECK_IST_INDEX);
        }
        idt
    };
}

/// Every `Entry<F>` has the same layout, so the IDT can be viewed as one uniform array.
/// Used over InterruptDescriptorTable::slice_mut() in order to also set the lower Entries
fn entries_mut(idt: &mut InterruptDescriptorTable) -> &mut [Entry<HandlerFunc>; 256] {
    unsafe { &mut *(idt as *mut InterruptDescriptorTable).cast() }
}

pub unsafe fn load() {
    without_interrupts(|| IDT.load() );
}

core::arch::global_asm!(
    ".balign {stub_size}",
    ".global vector_stubs",
    "vector_stubs:",
    ".set vector_index, 0",
    ".rept 256",
    "   .balign {stub_size}",
    "   .if !((vector_index == 8) || (vector_index >= 10 && vector_index <= 14) || (vector_index == 17) || (vector_index == 21) || (vector_index == 29) || (vector_index == 30))",
    "       push 0",
    "   .endif",
    "   push vector_index",
    "   jmp interrupt_common",
    "   .set vector_index, vector_index + 1",
    ".endr",
    ".balign {stub_size}",
    stub_size = const STUB_SIZE,
);

const STUB_SIZE: usize = 16;

unsafe extern "C" {
    static vector_stubs: [[u8; STUB_SIZE]; 256];
}

pub extern "x86-interrupt" fn double_fault_handler(
    stack_frame: InterruptStackFrame,
    error_code: u64,
) -> ! {
    ensure_kernel_gs();
    panic!(
        "Double Fault! Error Code: {}. Stack Frame:\n{:#x?}",
        error_code, stack_frame
    )
}

pub extern "x86-interrupt" fn non_maskable_handler(_stack_frame: InterruptStackFrame) {
    crate::halt_loop()
}

pub extern "x86-interrupt" fn machine_check_handler(stack_frame: InterruptStackFrame) -> ! {
    ensure_kernel_gs();
    panic!("Machine Check!\n{:#x?}", stack_frame)
}

fn ensure_kernel_gs() {
    if (GsBase::read().as_u64() as i64) >= 0 {
        unsafe { GS::swap() };
    }
}

pub mod vectors {
    use core::ops::Range;

    use x86_64::structures::idt::ExceptionVector;

    pub const BREAKPOINT_EXCEPTION_VECTOR: u8 = ExceptionVector::Breakpoint as u8;
    pub const PAGE_FAULT_VECTOR: u8 = ExceptionVector::Page as u8;
    pub const SYSCALL_VECTOR: u8 = 0x56;
    pub const EXCEPTION_VECTORS_RANGE: Range<u8> = 0..32;
}
