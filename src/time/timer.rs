use core::{cmp::Reverse, task::Waker};

use crate::arch::cpu::current_cpu;
use crate::interrupt::{InterruptListener, local_controller};
use crate::time::{KernelInstant, uptime};

#[derive(Debug)]
pub struct Timer {
    deadline: KernelInstant,
    waker: Waker,
}

impl PartialEq for Timer {
    fn eq(&self, other: &Self) -> bool {
        self.deadline == other.deadline
    }
}

impl Eq for Timer {}

impl PartialOrd for Timer {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Timer {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.deadline.cmp(&other.deadline)
    }
}

impl Timer {
    pub fn new(deadline: KernelInstant, waker: Waker) -> Self {
        Self {
            deadline,
            waker,
        }
    }

    pub fn expired(&self) -> bool {
        uptime() >= self.deadline
    }

    pub fn register(self) {
        let deadline = self.deadline;
        let mut timers = current_cpu().timers.borrow_mut();
        let is_earliest = timers.peek().is_none_or(|Reverse(t)| deadline < t.deadline);
        timers.push(Reverse(self));
        if is_earliest {
            local_controller().unwrap().set_deadline(Some(deadline));
        }
    }
}

pub async fn expire_timers(mut listener: InterruptListener) {
    loop {
        listener.wait().await;
        let mut timers = current_cpu().timers.borrow_mut();
        let now = uptime();
        while timers.peek().is_some_and(|Reverse(t)| t.deadline <= now) {
            timers.pop().unwrap().0.waker.wake();
        }
        local_controller().unwrap().set_deadline(timers.peek().map(|Reverse(t)| t.deadline));
    }
}
