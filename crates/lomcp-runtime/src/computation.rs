//! Coordinate native work with lease renewal without losing cancellation cleanup.
use crate::{Cancellation, Error};
use std::future::Future;
use tokio::time::Interval;

pub(crate) async fn compute_with_heartbeat<T, F, H, P>(
    work: F,
    shutdown: &Cancellation,
    cancel: &Cancellation,
    heartbeat: &mut Interval,
    mut pulse: H,
) -> Result<T, Error>
where
    F: Future<Output = Result<T, Error>>,
    H: FnMut() -> P,
    P: Future<Output = Result<(), Error>>,
{
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => { cancel.cancel(); let _ = work.await; return Err(Error::ShuttingDown); },
            // A slow renewal can leave every following tick ready. Poll work
            // first so that backlog cannot prevent its first poll or completion.
            // The caller still fences the subsequent publication separately.
            result = &mut work => return result,
            _ = heartbeat.tick() => {
                if pulse().await.is_err() {
                    cancel.cancel(); let _ = work.await; return Err(Error::Cancelled);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        time::Duration,
    };

    async fn overdue_interval() -> Interval {
        let mut interval = tokio::time::interval(Duration::from_millis(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        interval
    }

    #[tokio::test]
    async fn slow_heartbeats_cannot_starve_work() {
        let mut interval = overdue_interval().await;
        let pulses = AtomicUsize::new(0);
        let polled = AtomicBool::new(false);
        let work = async {
            polled.store(true, Ordering::SeqCst);
            tokio::task::yield_now().await;
            Ok(7usize)
        };
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            compute_with_heartbeat(
                work,
                &Cancellation::default(),
                &Cancellation::default(),
                &mut interval,
                || {
                    let index = pulses.fetch_add(1, Ordering::SeqCst);
                    async move {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        if index >= 4 {
                            Err(Error::Cancelled)
                        } else {
                            Ok(())
                        }
                    }
                },
            ),
        )
        .await
        .expect("coordination must finish without a real server timeout");
        assert!(
            matches!(result, Ok(7)),
            "work must finish before renewals exhaust"
        );
        assert!(polled.load(Ordering::SeqCst));
        assert!(pulses.load(Ordering::SeqCst) >= 1);
    }

    #[tokio::test]
    async fn shutdown_wins_over_ready_work_and_drains_after_cancelling() {
        let mut interval = overdue_interval().await;
        let shutdown = Cancellation::default();
        shutdown.cancel();
        let cancel = Cancellation::default();
        let drained = AtomicBool::new(false);
        let work = async {
            drained.store(true, Ordering::SeqCst);
            Ok(7usize)
        };
        let result = compute_with_heartbeat(work, &shutdown, &cancel, &mut interval, || async {
            panic!("shutdown must precede renewal")
        })
        .await;
        assert!(matches!(result, Err(Error::ShuttingDown)));
        assert!(cancel.is_cancelled() && drained.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn renewal_failure_cancels_work_and_waits_for_cleanup() {
        let mut interval = overdue_interval().await;
        let cancel = Cancellation::default();
        let drained = AtomicBool::new(false);
        let work = async {
            cancel.cancelled().await;
            drained.store(true, Ordering::SeqCst);
            Ok(7usize)
        };
        let result = compute_with_heartbeat(
            work,
            &Cancellation::default(),
            &cancel,
            &mut interval,
            || async { Err(Error::Protocol) },
        )
        .await;
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(cancel.is_cancelled() && drained.load(Ordering::SeqCst));
    }
}
