use core::ptr::null_mut;

use x86_64::VirtAddr;
use x86_64::registers::control::Cr2;
use x86_64::registers::model_specific::{FsBase, KernelGsBase};
use x86_64::registers::rflags::RFlags;
use x86_64::structures::idt::PageFaultErrorCode;
use x86_64::structures::tss::TaskStateSegment;

use crate::arch::cpu::CpuLocal;
use crate::arch::gdt::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use crate::interrupt::guard::InterruptGuard;
use crate::memory::KERNEL_ADDRESS_SPACE;
use crate::memory::address_space::AddressSpace;

use super::cpu::current_cpu;
use super::idt::vectors::{EXCEPTION_VECTORS_RANGE, PAGE_FAULT_VECTOR, SYSCALL_VECTOR};
use super::trap::TrapFrame;

#[repr(C)]
#[derive(Debug, Clone, Default)]
pub struct UserContext {
    pub fsbase: u64,
    pub gsbase: u64,
    pub frame: TrapFrame,
}

impl UserContext {
    pub fn new(code_entry: VirtAddr, stack_top: VirtAddr) -> Self {
        let mut user_ctx = UserContext::default();
        user_ctx.frame.rip = code_entry.as_u64();
        user_ctx.frame.rsp = stack_top.as_u64();
        user_ctx.frame.cs = USER_CODE_SELECTOR.0 as u64;
        user_ctx.frame.ss = USER_DATA_SELECTOR.0 as u64;
        user_ctx
    }
}

const KERNEL_STACK_TOP_OFFSET: usize = core::mem::offset_of!(CpuLocal, kernel_stack_top);
const TSS_RSP0_OFFSET: usize = core::mem::offset_of!(CpuLocal, tss) + core::mem::offset_of!(TaskStateSegment, privilege_stack_table);
const USER_RSP_SCRATCH_OFFSET: usize = core::mem::offset_of!(CpuLocal, tss)
    + core::mem::offset_of!(TaskStateSegment, privilege_stack_table) + 2 * 8;
const USER_FRAME_OFFSET: usize = core::mem::offset_of!(CpuLocal, user_frame);

#[unsafe(naked)]
unsafe extern "C" fn enter_user_naked(ctx: *mut TrapFrame) {
    core::arch::naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov gs:{kst}, rsp",
        "mov gs:{rsp0}, rsp",
        "mov rsp, rdi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rbp",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rbx",
        "pop rax",
        "add rsp, 16", // skip vector + error_code
        "swapgs",
        "iretq",
        kst = const KERNEL_STACK_TOP_OFFSET,
        rsp0 = const TSS_RSP0_OFFSET,
    );
}

core::arch::global_asm!(
    ".global interrupt_common",
    "interrupt_common:", // stack: vector, error, iret frame
    "test qword ptr [rsp + 24], 3",
    "jz save_regs",
    "swapgs",
    "save_regs:",
    "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
    "push r8",  "push r9",  "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
    "cld",
    "mov rdi, rsp", // &mut TrapFrame
    "call {trap}",
    "test qword ptr [rsp + 144], 3", // CS, past 15 GPRs + vector + error
    "jnz user_return",
    // Back to kernel code:
    "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
    "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
    "add rsp, 16", // vector + error
    "iretq",

    "user_return:",
    "mov rsi, rsp",
    "mov rdi, gs:{frame}",
    "mov ecx, {frame_qwords}",
    "rep movsq",
    "mov rsp, gs:{kst}",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop rbp", "pop rbx",
    "ret",

    ".global syscall_entry",
    "syscall_entry:",
    "swapgs",
    "mov gs:{user_rsp}, rsp",
    "mov rsp, gs:{kst}",
    "and rsp, -16", // align like the CPU does for interrupts
    "push {user_ss}",
    "push qword ptr gs:{user_rsp}",
    "push r11",
    "push {user_cs}",
    "push rcx",
    "push 0",
    "push {syscall_vector}",
    "jmp save_regs",

    trap = sym super::trap::trap,
    user_rsp = const USER_RSP_SCRATCH_OFFSET,
    frame = const USER_FRAME_OFFSET,
    kst = const KERNEL_STACK_TOP_OFFSET,
    frame_qwords = const size_of::<TrapFrame>() / 8,
    user_ss = const USER_DATA_SELECTOR.0,
    user_cs = const USER_CODE_SELECTOR.0,
    syscall_vector = const SYSCALL_VECTOR,
);

unsafe extern "C" {
    pub fn syscall_entry() -> !;
}

#[derive(Debug)]
pub enum UserExit {
    Syscall,
    PageFault { address: VirtAddr, error_code: PageFaultErrorCode },
    Exception { vector: u8, error_code: u64 },
    Interrupted,
}

pub unsafe fn enter_user(ctx: &mut UserContext, address_space: &AddressSpace) -> UserExit {
    let _irq = InterruptGuard::new();
    ctx.frame.rflags = sanitize_user_flags(ctx.frame.rflags);
    FsBase::write(VirtAddr::new(ctx.fsbase));
    KernelGsBase::write(VirtAddr::new(ctx.gsbase));
    unsafe { address_space.activate(); }
    let frame_ptr = &raw mut ctx.frame;
    current_cpu().user_frame.set(frame_ptr);
    unsafe { enter_user_naked(frame_ptr) };
    current_cpu().user_frame.set(null_mut());
    unsafe { KERNEL_ADDRESS_SPACE.get().unwrap().activate(); }
    ctx.fsbase = FsBase::read().as_u64();
    ctx.gsbase = KernelGsBase::read().as_u64();
    match ctx.frame.vector as u8 {
        PAGE_FAULT_VECTOR => UserExit::PageFault { address: Cr2::read().expect("Cr2 read failed"), error_code: PageFaultErrorCode::from_bits_truncate(ctx.frame.error_code) },
        SYSCALL_VECTOR => UserExit::Syscall,
        vector if EXCEPTION_VECTORS_RANGE.contains(&vector) => UserExit::Exception { vector, error_code: ctx.frame.error_code },
        _ => UserExit::Interrupted,
    }
}

fn sanitize_user_flags(flags: u64) -> u64 {
    const USER_RFLAGS: RFlags = RFlags::CARRY_FLAG.union(RFlags::PARITY_FLAG).union(RFlags::AUXILIARY_CARRY_FLAG)
        .union(RFlags::ZERO_FLAG).union(RFlags::SIGN_FLAG).union(RFlags::DIRECTION_FLAG).union(RFlags::OVERFLOW_FLAG);

    (flags & USER_RFLAGS.bits()) | RFlags::INTERRUPT_FLAG.bits()
}
