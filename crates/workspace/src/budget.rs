use crate::Error;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;

/// One monotonic deadline shared by every stage of an IO operation or pass.
/// Clones share cancellation; capping a view never extends its deadline.
#[derive(Clone)]
pub struct IoBudget {
    deadline: Instant,
    signal: Arc<Signal>,
}
impl IoBudget {
    pub fn new(timeout: Duration) -> Self {
        let now = Instant::now();
        Self {
            // Invalid caller durations fail closed instead of panicking.
            deadline: now.checked_add(timeout).unwrap_or(now),
            signal: Arc::new(Signal::default()),
        }
    }
    pub fn cancel(&self) {
        self.signal.cancel();
    }
    pub fn check(&self) -> Result<(), Error> {
        self.remaining().map(|_| ())
    }
    pub fn remaining(&self) -> Result<Duration, Error> {
        if self.signal.is_cancelled() {
            return Err(Error::StorageUnavailable);
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|v| !v.is_zero())
            .ok_or(Error::StorageUnavailable)
    }
    pub(crate) fn capped(&self, timeout: Duration) -> Self {
        Self {
            deadline: self.deadline.min(Instant::now() + timeout),
            signal: self.signal.clone(),
        }
    }
    pub(crate) async fn cancelled(&self) {
        self.signal.cancelled().await;
    }
}

#[derive(Default)]
pub(crate) struct Signal {
    stopped: AtomicBool,
    notify: Notify,
}
impl Signal {
    pub(crate) fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }
    pub(crate) fn is_cancelled(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    pub(crate) async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            // Register before checking the atomic, so notify_waiters cannot
            // fall between the state check and waiter registration.
            notified.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}
