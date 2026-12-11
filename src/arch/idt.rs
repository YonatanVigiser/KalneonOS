use lazy_static::lazy_static;
use x86_64::{PrivilegeLevel, VirtAddr};
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::structures::idt::{Entry, HandlerFunc, InterruptDescriptorTable, InterruptStackFrame};

use crate::interrupt::apic::SYSCALL_VECTOR;


lazy_static! {
    static ref IDT: InterruptDescriptorTable = {
        let mut idt = InterruptDescriptorTable::new();
        let stubs = unsafe { &vector_stubs };
        for (entry, stub) in entries_mut(&mut idt).iter_mut().zip(stubs) {
            unsafe { entry.set_handler_addr(VirtAddr::from_ptr(stub)); }
        }
        unsafe { idt[SYSCALL_VECTOR as u8].set_handler_addr(VirtAddr::from_ptr(&stubs[SYSCALL_VECTOR as usize]))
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
    ".altmacro",
    ".macro VECTOR_STUB n",
    "  .balign {stub_size}",
    "  .if !((\\n == 8) || (\\n >= 10 && \\n <= 14) || (\\n == 17) || (\\n == 21) || (\\n == 29) || (\\n == 30))",
    "    push 0",
    "  .endif",
    "  push \\n",
    "  jmp interrupt_common",
    ".endm",
    ".balign {stub_size}",
    ".global vector_stubs",
    "vector_stubs:",
    ".set i, 0",
    ".rept 256",
    "  VECTOR_STUB %i",
    "  .set i, i + 1",
    ".endr",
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
    panic!(
        "Double Fault! Error Code: {}. Stack Frame:\n{:#?}",
        error_code, stack_frame
    )
}

pub extern "x86-interrupt" fn non_maskable_handler(_stack_frame: InterruptStackFrame) {
    crate::halt_loop()
}

pub extern "x86-interrupt" fn machine_check_handler(_stack_frame: InterruptStackFrame) -> ! {
    crate::halt_loop()
}
