use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};
use tokio::task::JoinHandle;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownReason {
    Deadline,
    TaskFailed,
    MetadataFailed,
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownWait {
    Lock,
    Worker,
    Maintenance,
    Metadata,
}

/// Snapshot at the failure observation, not authority for job/lease state.
/// Only fixed vocabulary and bounded task counts can enter this diagnostic.
#[derive(Clone, Debug, Serialize)]
pub struct ShutdownFailure {
    pub reason: ShutdownReason,
    pub waiting_for: ShutdownWait,
    pub elapsed_ms: u64,
    pub unjoined_worker_tasks: Option<usize>,
    pub unjoined_maintenance_tasks: Option<usize>,
    pub phases: BTreeMap<&'static str, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub io: Option<Box<crate::IoSnapshot>>,
}
impl ShutdownFailure {
    pub(crate) fn snapshot(
        reason: ShutdownReason,
        waiting_for: ShutdownWait,
        started: Instant,
        tasks: Option<&[TrackedTask]>,
    ) -> Self {
        let mut phases = BTreeMap::new();
        let mut workers = 0;
        let mut maintenance = 0;
        if let Some(tasks) = tasks {
            for task in tasks {
                match task.role {
                    Role::Worker => workers += 1,
                    Role::Maintenance => maintenance += 1,
                }
                *phases.entry(task.phase.name()).or_insert(0) += 1;
            }
        }
        Self {
            reason,
            waiting_for,
            elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            unjoined_worker_tasks: tasks.map(|_| workers),
            unjoined_maintenance_tasks: tasks.map(|_| maintenance),
            phases,
            io: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Role {
    Worker,
    Maintenance,
}
impl Role {
    pub(crate) fn waiting_for(self) -> ShutdownWait {
        match self {
            Self::Worker => ShutdownWait::Worker,
            Self::Maintenance => ShutdownWait::Maintenance,
        }
    }
}
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum Phase {
    Idle,
    Claiming,
    Reading,
    Computing,
    Publishing,
    RecordingFailure,
    MaintenanceQueued,
    RecoveringLeases,
    CleaningMetadata,
    DeletingArtifacts,
    RecoveringPublications,
    Stopped,
}
#[derive(Clone)]
pub(crate) struct TaskPhase(Arc<AtomicU8>);
impl TaskPhase {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicU8::new(Phase::Idle as u8)))
    }
    pub(crate) fn set(&self, phase: Phase) {
        self.0.store(phase as u8, Ordering::Relaxed);
    }
    fn name(&self) -> &'static str {
        let value = self.0.load(Ordering::Relaxed);
        match value {
            v if v == Phase::Idle as u8 => "idle",
            v if v == Phase::Claiming as u8 => "claiming",
            v if v == Phase::Reading as u8 => "reading",
            v if v == Phase::Computing as u8 => "computing",
            v if v == Phase::Publishing as u8 => "publishing",
            v if v == Phase::RecordingFailure as u8 => "recording_failure",
            v if v == Phase::MaintenanceQueued as u8 => "maintenance_queued",
            v if v == Phase::RecoveringLeases as u8 => "recovering_leases",
            v if v == Phase::CleaningMetadata as u8 => "cleaning_metadata",
            v if v == Phase::DeletingArtifacts as u8 => "deleting_artifacts",
            v if v == Phase::RecoveringPublications as u8 => "recovering_publications",
            v if v == Phase::Stopped as u8 => "stopped",
            _ => "unknown",
        }
    }
}
pub(crate) struct TrackedTask {
    pub(crate) role: Role,
    pub(crate) phase: TaskPhase,
    pub(crate) handle: JoinHandle<()>,
}
impl TrackedTask {
    pub(crate) fn spawn(
        role: Role,
        phase: TaskPhase,
        future: impl Future<Output = ()> + Send + 'static,
    ) -> Self {
        let state = phase.clone();
        let handle = tokio::spawn(async move {
            future.await;
            state.set(Phase::Stopped);
        });
        Self {
            role,
            phase,
            handle,
        }
    }
}
