use crate::Error;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::{Semaphore, watch};

#[derive(Clone)]
pub struct Cancellation(Arc<watch::Sender<bool>>);
impl Default for Cancellation {
    fn default() -> Self {
        Self::new()
    }
}
impl Cancellation {
    pub fn new() -> Self {
        Self(Arc::new(watch::channel(false).0))
    }
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }
    async fn cancelled(&self) {
        let mut receiver = self.0.subscribe();
        loop {
            if *receiver.borrow_and_update() {
                return;
            }
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }
}

pub struct CombinedCancellation {
    local: Cancellation,
    request: Cancellation,
    shutdown: Cancellation,
}
impl CombinedCancellation {
    pub fn is_cancelled(&self) -> bool {
        self.local.is_cancelled() || self.request.is_cancelled() || self.shutdown.is_cancelled()
    }
    async fn cancelled(&self) {
        tokio::select! { _=self.local.cancelled()=>(),_=self.request.cancelled()=>(),_=self.shutdown.cancelled()=>() }
    }
}

struct CancelOnDrop(Cancellation);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PoolStats {
    pub running: usize,
    pub queued: usize,
    pub peak_running: usize,
    pub workers: usize,
}

struct Inner {
    running: Arc<Semaphore>,
    queue: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    slots: Mutex<Vec<usize>>,
    active: AtomicUsize,
    peak: AtomicUsize,
    admitted: AtomicUsize,
    public_handles: AtomicUsize,
    workers: usize,
    shutdown: Cancellation,
}
pub struct Scheduler(Arc<Inner>);
impl Clone for Scheduler {
    fn clone(&self) -> Self {
        self.0.public_handles.fetch_add(1, Ordering::AcqRel);
        Self(self.0.clone())
    }
}
impl Drop for Scheduler {
    fn drop(&mut self) {
        if self.0.public_handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.shutdown.cancel();
        }
    }
}
impl Scheduler {
    pub fn from_config(config: &lomcp_config::LibreOffice) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self::new(
            config.workers,
            config.max_queue,
            config.max_buffered_mb * 1024,
        ))
    }
    pub(crate) fn new(workers: usize, queue: usize, buffer_kib: usize) -> Self {
        Self(Arc::new(Inner {
            running: Arc::new(Semaphore::new(workers)),
            queue: Arc::new(Semaphore::new(queue + workers)),
            bytes: Arc::new(Semaphore::new(buffer_kib)),
            slots: Mutex::new((0..workers).rev().collect()),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            admitted: AtomicUsize::new(0),
            public_handles: AtomicUsize::new(1),
            workers,
            shutdown: Cancellation::new(),
        }))
    }
    pub fn stats(&self) -> PoolStats {
        let running = self.0.active.load(Ordering::Acquire);
        PoolStats {
            running,
            queued: self
                .0
                .admitted
                .load(Ordering::Acquire)
                .saturating_sub(running),
            peak_running: self.0.peak.load(Ordering::Acquire),
            workers: self.0.workers,
        }
    }
    pub async fn shutdown(&self) {
        self.0.shutdown.cancel();
        while self.0.admitted.load(Ordering::Acquire) > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
    pub async fn execute<T, F>(
        &self,
        kib: usize,
        request: Cancellation,
        work: F,
    ) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(usize, CombinedCancellation) -> Result<T, Error> + Send + 'static,
    {
        if self.0.shutdown.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // Waiting jobs are admitted without an unbounded semaphore wait. Bytes
        // and queue places remain owned by the actor when its caller is dropped.
        let bytes = self
            .0
            .bytes
            .clone()
            .try_acquire_many_owned(u32::try_from(kib).map_err(|_| Error::Capacity)?)
            .map_err(|_| Error::Capacity)?;
        let queue = self
            .0
            .queue
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Capacity)?;
        self.0.admitted.fetch_add(1, Ordering::AcqRel);
        let admitted = Admission(self.0.clone());
        let local = Cancellation::new();
        let guard = CancelOnDrop(local.clone());
        let cancel = CombinedCancellation {
            local,
            request,
            shutdown: self.0.shutdown.clone(),
        };
        let inner = self.0.clone();
        // This task is private: clients cannot abort it and free a live slot.
        let task = tokio::spawn(async move {
            let permit = tokio::select! { biased;
                _=cancel.cancelled()=>return Err(Error::Cancelled),
                result=inner.running.clone().acquire_owned()=>result.map_err(|_|Error::Supervisor)?,
            };
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let slot = inner
                .slots
                .lock()
                .map_err(|_| Error::Supervisor)?
                .pop()
                .ok_or(Error::Supervisor)?;
            let active = inner.active.fetch_add(1, Ordering::AcqRel) + 1;
            inner.peak.fetch_max(active, Ordering::AcqRel);
            let slot_guard = Slot { inner, slot };
            // The blocking owner keeps its permit across child kill/wait and
            // scratch cleanup, even if the Tokio caller/runtime drops its future.
            tokio::task::spawn_blocking(move || {
                // Return the slot before waking the next permit waiter. The
                // opposite drop order lets it acquire a permit while no slot
                // has yet been returned, producing a spurious supervisor error.
                let _owners = (slot_guard, permit, bytes, admitted, queue);
                work(slot, cancel)
            })
            .await
            .map_err(|_| Error::Supervisor)?
        });
        let result = task.await.map_err(|_| Error::Supervisor)?;
        drop(guard);
        result
    }
}
struct Admission(Arc<Inner>);
impl Drop for Admission {
    fn drop(&mut self) {
        self.0.admitted.fetch_sub(1, Ordering::AcqRel);
    }
}
struct Slot {
    inner: Arc<Inner>,
    slot: usize,
}
impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut slots) = self.inner.slots.lock() {
            slots.push(self.slot);
        }
        self.inner.active.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};
    async fn until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "pool state did not reach handshake"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configured_limits_one_two_four_are_shared_across_clones() {
        for workers in [1, 2, 4] {
            let config =
                lomcp_config::Config::parse(&format!("[lo_bridge]\nworkers={workers}")).unwrap();
            let pool = Scheduler::from_config(&config.lo_bridge).unwrap();
            let release = Arc::new(AtomicBool::new(false));
            let actual = Arc::new(AtomicUsize::new(0));
            let peak = Arc::new(AtomicUsize::new(0));
            let mut tasks = Vec::new();
            for _ in 0..workers * 3 {
                let pool = pool.clone();
                let release = release.clone();
                let actual = actual.clone();
                let peak = peak.clone();
                tasks.push(tokio::spawn(async move {
                    pool.execute(1, Cancellation::new(), move |_, cancel| {
                        let count = actual.fetch_add(1, Ordering::AcqRel) + 1;
                        peak.fetch_max(count, Ordering::AcqRel);
                        while !release.load(Ordering::Acquire) && !cancel.is_cancelled() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        actual.fetch_sub(1, Ordering::AcqRel);
                        Ok(())
                    })
                    .await
                    .unwrap()
                }));
            }
            // A reserved running slot precedes entry into spawn_blocking.
            // Observe the actual held closures before asserting their peak.
            until(|| {
                actual.load(Ordering::Acquire) == workers
                    && pool.stats().running == workers
                    && pool.stats().queued == workers * 2
            })
            .await;
            assert_eq!(peak.load(Ordering::Acquire), workers);
            release.store(true, Ordering::Release);
            for task in tasks {
                task.await.unwrap();
            }
            assert_eq!(pool.stats().running, 0);
            assert_eq!(pool.stats().queued, 0);
            assert_eq!(pool.stats().peak_running, workers);
        }
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bounded_queue_and_byte_budget_reject_excess_and_cancel_queued_work() {
        let pool = Scheduler::new(1, 1, 2);
        let cancel = Cancellation::new();
        let clone = pool.clone();
        let first_cancel = cancel.clone();
        let first = tokio::spawn(async move {
            clone
                .execute(1, first_cancel, |_, cancel| {
                    while !cancel.is_cancelled() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err::<(), _>(Error::Cancelled)
                })
                .await
        });
        until(|| pool.stats().running == 1).await;
        let queued_cancel = Cancellation::new();
        let token = queued_cancel.clone();
        let clone = pool.clone();
        let executed = Arc::new(AtomicBool::new(false));
        let flag = executed.clone();
        let queued = tokio::spawn(async move {
            clone
                .execute(1, token, move |_, _| {
                    flag.store(true, Ordering::Release);
                    Ok(())
                })
                .await
        });
        until(|| pool.stats().queued == 1).await;
        assert!(matches!(
            pool.execute(1, Cancellation::new(), |_, _| Ok(())).await,
            Err(Error::Capacity)
        ));
        queued_cancel.cancel();
        assert!(matches!(queued.await.unwrap(), Err(Error::Cancelled)));
        assert!(!executed.load(Ordering::Acquire));
        cancel.cancel();
        assert!(matches!(first.await.unwrap(), Err(Error::Cancelled)));
        pool.shutdown().await;
        assert_eq!(pool.stats().running, 0);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropped_caller_cannot_release_a_slot_before_cleanup_finishes() {
        let pool = Scheduler::new(1, 2, 4);
        let cleanup_started = Arc::new(AtomicBool::new(false));
        let cleanup_release = Arc::new(AtomicBool::new(false));
        let clone = pool.clone();
        let started = cleanup_started.clone();
        let release = cleanup_release.clone();
        let first = tokio::spawn(async move {
            clone
                .execute(1, Cancellation::new(), move |_, cancel| {
                    while !cancel.is_cancelled() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    started.store(true, Ordering::Release);
                    while !release.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err::<(), _>(Error::Cancelled)
                })
                .await
        });
        until(|| pool.stats().running == 1).await;
        first.abort();
        let _ = first.await;
        until(|| cleanup_started.load(Ordering::Acquire)).await;
        let second_started = Arc::new(AtomicBool::new(false));
        let flag = second_started.clone();
        let clone = pool.clone();
        let second = tokio::spawn(async move {
            clone
                .execute(1, Cancellation::new(), move |_, _| {
                    flag.store(true, Ordering::Release);
                    Ok(())
                })
                .await
                .unwrap()
        });
        until(|| pool.stats().queued == 1).await;
        assert!(!second_started.load(Ordering::Acquire));
        assert_eq!(pool.stats().running, 1);
        cleanup_release.store(true, Ordering::Release);
        second.await.unwrap();
        assert_eq!(pool.stats().peak_running, 1);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_or_panicking_work_does_not_leak_capacity() {
        let pool = Scheduler::new(1, 1, 2);
        assert!(matches!(
            pool.execute::<(), _>(1, Cancellation::new(), |_, _| Err(Error::ProcessFailed))
                .await,
            Err(Error::ProcessFailed)
        ));
        assert!(matches!(
            pool.execute::<(), _>(1, Cancellation::new(), |_, _| panic!(
                "intentional supervisor fault fixture"
            ))
            .await,
            Err(Error::Supervisor)
        ));
        pool.execute(1, Cancellation::new(), |slot, _| {
            assert_eq!(slot, 0);
            Ok(())
        })
        .await
        .unwrap();
        pool.shutdown().await;
        assert_eq!(pool.stats().running, 0);
        assert_eq!(pool.stats().queued, 0);
    }
}

#[cfg(test)]
mod turnover_tests {
    use super::*;
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn rapid_turnover_never_wakes_a_permit_without_a_slot() {
        let pool = Scheduler::new(4, 2000, 4096);
        let mut jobs = Vec::new();
        for _ in 0..2000 {
            let clone = pool.clone();
            jobs.push(tokio::spawn(async move {
                clone
                    .execute(1, Cancellation::new(), |slot, _| Ok(slot))
                    .await
            }));
        }
        for job in jobs {
            assert!(job.await.unwrap().unwrap() < 4);
        }
        assert_eq!(pool.stats().running, 0);
        assert_eq!(pool.stats().queued, 0);
        assert!(pool.stats().peak_running <= 4);
    }
}
