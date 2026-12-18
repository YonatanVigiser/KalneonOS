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
                    log::warn!("Page fault for user task: {:#x} named {}, at address: {:#x}, with error code: {:#x}.\nTask Terminated. {:#x?}",
                        current_task_id.0, EXECUTOR.get().unwrap().get_task(current_task_id).unwrap().name, address.as_u64(), error_code, self_ref.ctx);
                    return Poll::Ready(());
                },
                UserExit::Exception { vector, error_code } => {
                    log::warn!("Exception {:#x} for user task: {:#x} named {}, at address: {:#x}, with error code: {:#x}.\nTask Terminated. {:#x?}",
                        vector, current_task_id.0, EXECUTOR.get().unwrap().get_task(current_task_id).unwrap().name, self_ref.ctx.frame.rip, error_code, self_ref.ctx);
                    return Poll::Ready(());
                }
            }
        }
    }
}
