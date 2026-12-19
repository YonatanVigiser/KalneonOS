use core::{
    pin::Pin,
    task::{Context, Poll},
};

use crate::time::{KernelDuration, KernelInstant, timer::Timer, uptime};

#[must_use]
pub struct Sleep {
    deadline: KernelInstant,
    registered: bool,
}

pub fn sleep(duration: KernelDuration) -> Sleep {
    sleep_until(uptime() + duration)
}

pub fn sleep_until(deadline: KernelInstant) -> Sleep {
    Sleep { deadline, registered: false }
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let timer = Timer::new(self.deadline, cx.waker().clone());
        if timer.expired() {
            return Poll::Ready(());
        }
        if !self.registered {
            timer.register();
            self.registered = true;
        }
        Poll::Pending
    }
}
