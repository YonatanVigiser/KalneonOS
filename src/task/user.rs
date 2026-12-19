use core::pin::Pin;
use core::task::{Context, Poll};

use crate::arch::context::{UserContext, UserExit, enter_user};
use crate::arch::cpu::current_cpu;
use crate::memory::address_space::AddressSpace;
use crate::task::executor::EXECUTOR;

#[derive(Debug)]
pub struct UserTask {
    pub address_space: AddressSpace,
    pub ctx: UserContext,
}

impl Future for UserTask {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let self_ref = &mut *self;
        let current_task_id = current_cpu().current_task_id.get().unwrap();
        loop {
            match unsafe { enter_user(&mut self_ref.ctx, &self_ref.address_space) } {
                UserExit::Syscall => { todo!("Dispatch & Handle user syscalls!") },
                UserExit::Interrupted => {
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                },
                UserExit::PageFault { address, error_code } => {
                    let name = EXECUTOR.get().unwrap().get_task(current_task_id).unwrap().name;
                    let frame = &self_ref.ctx.frame;
                    log::warn!("Page fault in user task {:#x} ({}): address {:#x}, rip {:#x}, rsp {:#x}, error {:#x}. Task terminated",
                        current_task_id.0, name, address.as_u64(), frame.rip, frame.rsp, error_code);
                    log::warn!("Registers: {:x?}", frame);
                    return Poll::Ready(());
                },
                UserExit::Exception { vector, error_code } => {
                    let name = EXECUTOR.get().unwrap().get_task(current_task_id).unwrap().name;
                    let frame = &self_ref.ctx.frame;
                    log::warn!("Exception {:#x} in user task {:#x} ({}): rip {:#x}, rsp {:#x}, error {:#x}. Task terminated",
                        vector, current_task_id.0, name, frame.rip, frame.rsp, error_code);
                    log::warn!("Registers: {:x?}", frame);
                    return Poll::Ready(());
                }
            }
        }
    }
}
