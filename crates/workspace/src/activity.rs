//! Fixed-vocabulary observations for trusted embedding code, never authority.
use std::{
    cell::RefCell,
    marker::PhantomData,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IoPhase {
    Executing,
    AsyncWait,
    MetadataLock,
    MetadataSql,
    MetadataCommit,
    LocalRead,
    LocalWrite,
    LocalSync,
    RemoteAdmission,
    RemoteWait,
    Unknown = 255,
}
impl IoPhase {
    pub fn name(self) -> &'static str {
        match self {
            Self::Executing => "executing",
            Self::AsyncWait => "async_wait",
            Self::MetadataLock => "metadata_lock",
            Self::MetadataSql => "metadata_sql",
            Self::MetadataCommit => "metadata_commit",
            Self::LocalRead => "local_read",
            Self::LocalWrite => "local_write",
            Self::LocalSync => "local_sync",
            Self::RemoteAdmission => "remote_admission",
            Self::RemoteWait => "remote_wait",
            Self::Unknown => "unknown",
        }
    }
}

/// An operation owns this state; it contains no target or user-supplied data.
#[derive(Clone)]
pub struct IoTrace(Arc<AtomicU8>);
impl Default for IoTrace {
    fn default() -> Self {
        Self(Arc::new(AtomicU8::new(IoPhase::Executing as u8)))
    }
}
impl IoTrace {
    pub fn set(&self, phase: IoPhase) {
        self.0.store(phase as u8, Ordering::Relaxed);
    }
    pub fn phase(&self) -> IoPhase {
        match self.0.load(Ordering::Relaxed) {
            0 => IoPhase::Executing,
            1 => IoPhase::AsyncWait,
            2 => IoPhase::MetadataLock,
            3 => IoPhase::MetadataSql,
            4 => IoPhase::MetadataCommit,
            5 => IoPhase::LocalRead,
            6 => IoPhase::LocalWrite,
            7 => IoPhase::LocalSync,
            8 => IoPhase::RemoteAdmission,
            9 => IoPhase::RemoteWait,
            _ => IoPhase::Unknown,
        }
    }
    /// Install only for synchronous work on this thread, never across await.
    pub fn install(&self) -> TraceScope {
        TraceScope {
            previous: CURRENT.with(|slot| slot.replace(Some(self.clone()))),
            _local: PhantomData,
        }
    }
}
thread_local! { static CURRENT: RefCell<Option<IoTrace>> = const { RefCell::new(None) }; }

pub struct TraceScope {
    previous: Option<IoTrace>,
    _local: PhantomData<Rc<()>>,
}
impl Drop for TraceScope {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let _ = CURRENT.try_with(|slot| {
            slot.replace(previous);
        });
    }
}

/// Restores a nested subphase even during unwinding. Deliberately !Send/!Sync.
pub struct PhaseScope {
    previous: Option<(IoTrace, IoPhase)>,
    _local: PhantomData<Rc<()>>,
}
impl PhaseScope {
    pub fn enter(phase: IoPhase) -> Self {
        let previous = CURRENT.with(|slot| {
            slot.borrow().as_ref().map(|trace| {
                let previous = trace.phase();
                trace.set(phase);
                (trace.clone(), previous)
            })
        });
        Self {
            previous,
            _local: PhantomData,
        }
    }
}
impl Drop for PhaseScope {
    fn drop(&mut self) {
        if let Some((trace, phase)) = self.previous.take() {
            trace.set(phase);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_scopes_unwind_and_the_thread_does_not_keep_the_previous_operation() {
        let first = IoTrace::default();
        {
            let _root = first.install();
            let _sql = PhaseScope::enter(IoPhase::MetadataSql);
            let result = std::panic::catch_unwind(|| {
                let _commit = PhaseScope::enter(IoPhase::MetadataCommit);
                assert_eq!(first.phase(), IoPhase::MetadataCommit);
                panic!("fixture unwind");
            });
            assert!(result.is_err());
            assert_eq!(first.phase(), IoPhase::MetadataSql);
            let second = IoTrace::default();
            {
                let _nested = second.install();
                let _read = PhaseScope::enter(IoPhase::LocalRead);
                assert_eq!(second.phase(), IoPhase::LocalRead);
                assert_eq!(first.phase(), IoPhase::MetadataSql);
            }
            let _write = PhaseScope::enter(IoPhase::LocalWrite);
            assert_eq!(first.phase(), IoPhase::LocalWrite);
        }
        let _unobserved = PhaseScope::enter(IoPhase::RemoteWait);
        assert_eq!(first.phase(), IoPhase::Executing);
    }
    #[test]
    fn another_thread_can_observe_a_phase_without_inheriting_the_scope() {
        let trace = IoTrace::default();
        let _scope = trace.install();
        let _phase = PhaseScope::enter(IoPhase::MetadataLock);
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    assert_eq!(trace.phase(), IoPhase::MetadataLock);
                    let _unrelated = PhaseScope::enter(IoPhase::LocalWrite);
                    assert_eq!(trace.phase(), IoPhase::MetadataLock);
                })
                .join()
                .unwrap();
        });
    }
}
