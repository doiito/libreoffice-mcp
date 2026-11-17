//! A synchronous metadata operation carries one budget into its async driver.
//! Scope is thread-local because JobStore's blocking API never awaits while
//! holding it; worker commands receive an owned clone, not the thread local.
use super::ExternalDatabaseError;
use lomcp_workspace::IoBudget;
use std::{
    cell::RefCell,
    future::Future,
    marker::PhantomData,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    sync::{Mutex, MutexGuard, TryLockError},
    time::{Duration, Instant},
};

/// Shared by an owner's keeper and business connections. Runtime can shorten
/// it without waiting for a connection currently blocked in network IO.
pub(crate) struct ShutdownDeadline {
    epoch: Instant,
    nanos: AtomicU64,
}

impl Default for ShutdownDeadline {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            nanos: AtomicU64::new(u64::MAX),
        }
    }
}

impl ShutdownDeadline {
    pub(crate) fn shorten(&self, deadline: Instant) {
        let nanos = deadline
            .checked_duration_since(self.epoch)
            .unwrap_or_default()
            .as_nanos();
        self.nanos.fetch_min(
            u64::try_from(nanos).unwrap_or(u64::MAX - 1),
            Ordering::AcqRel,
        );
    }

    fn remaining(&self) -> Result<Option<Duration>, ExternalDatabaseError> {
        let deadline = self.nanos.load(Ordering::Acquire);
        if deadline == u64::MAX {
            return Ok(None);
        }
        let elapsed = u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        deadline
            .checked_sub(elapsed)
            .filter(|value| *value > 0)
            .map(|value| Some(Duration::from_nanos(value)))
            .ok_or(ExternalDatabaseError::Timeout)
    }
}

thread_local! {
    static CURRENT: RefCell<Vec<IoBudget>> = const { RefCell::new(Vec::new()) };
}

pub(crate) struct MetadataDeadline(usize, PhantomData<Rc<()>>);

impl MetadataDeadline {
    pub(crate) fn enter(budget: &IoBudget) -> Self {
        let length = CURRENT.with(|current| {
            let mut current = current.borrow_mut();
            let length = current.len();
            current.push(budget.clone());
            length
        });
        Self(length, PhantomData)
    }
}

impl Drop for MetadataDeadline {
    fn drop(&mut self) {
        CURRENT.with(|current| current.borrow_mut().truncate(self.0));
    }
}

pub(super) fn current() -> Vec<IoBudget> {
    CURRENT.with(|current| current.borrow().clone())
}

pub(super) fn check() -> Result<(), ExternalDatabaseError> {
    for budget in current() {
        budget.check().map_err(|_| ExternalDatabaseError::Timeout)?;
    }
    Ok(())
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, ExternalDatabaseError> {
    lock_with_shutdown(mutex, None)
}

pub(crate) fn lock_with_shutdown<'a, T>(
    mutex: &'a Mutex<T>,
    shutdown: Option<&ShutdownDeadline>,
) -> Result<MutexGuard<'a, T>, ExternalDatabaseError> {
    let budgets = current();
    if budgets.is_empty() && shutdown.is_none() {
        return mutex.lock().map_err(|_| ExternalDatabaseError::Closed);
    }
    loop {
        if let Some(shutdown) = shutdown {
            shutdown.remaining()?;
        }
        for budget in &budgets {
            budget.check().map_err(|_| ExternalDatabaseError::Timeout)?;
        }
        match mutex.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(_)) => return Err(ExternalDatabaseError::Closed),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

pub(super) async fn bounded<T>(
    timeout: Duration,
    budgets: Vec<IoBudget>,
    shutdown: Option<&ShutdownDeadline>,
    future: impl Future<Output = Result<T, ExternalDatabaseError>>,
) -> Result<T, ExternalDatabaseError> {
    let deadline = Instant::now() + timeout;
    tokio::pin!(future);
    loop {
        let mut remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(ExternalDatabaseError::Timeout)?;
        for budget in &budgets {
            remaining = remaining.min(
                budget
                    .remaining()
                    .map_err(|_| ExternalDatabaseError::Timeout)?,
            );
        }
        if let Some(shutdown) = shutdown
            && let Some(limit) = shutdown.remaining()?
        {
            remaining = remaining.min(limit);
        }
        tokio::select! {
            result = &mut future => {
                if Instant::now() >= deadline { return Err(ExternalDatabaseError::Timeout); }
                for budget in &budgets {
                    budget.check().map_err(|_| ExternalDatabaseError::Timeout)?;
                }
                if let Some(shutdown) = shutdown { shutdown.remaining()?; }
                return result;
            }
            _ = tokio::time::sleep(remaining.min(Duration::from_millis(10))) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn two_driver_stages_share_one_budget_and_nested_scope_cannot_extend_it() {
        // Leave a wide scheduling margin before stage two. The assertion is
        // about the shared deadline, not whether a 200 ms timer can run within
        // a 300 ms wall-clock window on a busy build host.
        let budget = IoBudget::new(Duration::from_secs(2));
        let _scope = MetadataDeadline::enter(&budget);
        bounded(Duration::from_secs(5), current(), None, async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok(())
        })
        .await
        .unwrap();
        let nested = IoBudget::new(Duration::from_secs(5));
        let _nested = MetadataDeadline::enter(&nested);
        let result = bounded(Duration::from_secs(5), current(), None, async {
            tokio::time::sleep(Duration::from_secs(4)).await;
            Ok(())
        })
        .await;
        assert_eq!(result, Err(ExternalDatabaseError::Timeout));
    }

    #[test]
    fn cancelled_budget_stops_mutex_wait_without_taking_or_poisoning_it() {
        let mutex = Mutex::new(());
        let held = mutex.lock().unwrap();
        let budget = IoBudget::new(Duration::from_secs(5));
        let _scope = MetadataDeadline::enter(&budget);
        let cancel = budget.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            cancel.cancel();
        });
        let started = Instant::now();
        assert!(matches!(lock(&mutex), Err(ExternalDatabaseError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(1));
        thread.join().unwrap();
        drop(held);
        assert!(mutex.try_lock().is_ok());
    }

    #[tokio::test]
    async fn shutdown_cuts_off_already_running_io_and_cannot_be_extended() {
        let shutdown = std::sync::Arc::new(ShutdownDeadline::default());
        let shared = shutdown.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            shared.shorten(Instant::now() + Duration::from_millis(50));
            shared.shorten(Instant::now() + Duration::from_secs(5));
        });
        let started = Instant::now();
        let result = bounded(Duration::from_secs(5), vec![], Some(&shutdown), async {
            tokio::time::sleep(Duration::from_secs(4)).await;
            Ok(())
        })
        .await;
        assert_eq!(result, Err(ExternalDatabaseError::Timeout));
        assert!(started.elapsed() < Duration::from_secs(1));
        thread.join().unwrap();
    }
}
