//! Bounded blocking IO and pre-reserved cancellation ownership.
use crate::Error;
use lomcp_job_store::{Enqueued, JobId, JobStore};
use lomcp_workspace::TenantId;
use lomcp_workspace::activity::{IoPhase, IoTrace};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinHandle,
};

pub const MAX_BLOCKING_OPERATIONS: usize = 32;
pub const MAX_PENDING_CANCELLATIONS: usize = 64;
pub const MAX_SUGGESTION_OPERATIONS: usize = 256;
pub const MAX_ACTIVE_OPERATIONS: usize = MAX_BLOCKING_OPERATIONS + 1 + MAX_SUGGESTION_OPERATIONS;
#[derive(Clone, Copy)]
#[repr(usize)]
pub enum IoOperation {
    Metadata,
    Resource,
    Admission,
    WorkerMetadata,
    WorkerInput,
    Publication,
    Maintenance,
    Cancellation,
    Suggestion,
}
impl IoOperation {
    fn name(self) -> &'static str {
        match self {
            Self::Metadata => "metadata_query",
            Self::Resource => "resource_read",
            Self::Admission => "admission",
            Self::WorkerMetadata => "worker_metadata",
            Self::WorkerInput => "worker_input",
            Self::Publication => "publication",
            Self::Maintenance => "maintenance",
            Self::Cancellation => "cancellation",
            Self::Suggestion => "suggestion_execution",
        }
    }
    const ALL: [Self; 9] = [
        Self::Metadata,
        Self::Resource,
        Self::Admission,
        Self::WorkerMetadata,
        Self::WorkerInput,
        Self::Publication,
        Self::Maintenance,
        Self::Cancellation,
        Self::Suggestion,
    ];
}
#[derive(Clone, Debug, Serialize)]
pub struct IoSnapshot {
    pub schema_version: u8,
    pub accepting: bool,
    pub in_flight: usize,
    pub pending_cancellations: usize,
    pub operation_failures: u64,
    pub cancellation_failures: u64,
    pub operations: BTreeMap<&'static str, usize>,
    pub activity: IoActivitySnapshot,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct IoActivitySnapshot {
    pub queued: BTreeMap<&'static str, usize>,
    pub executing: BTreeMap<&'static str, usize>,
    pub oldest_queued_ms: BTreeMap<&'static str, u64>,
    pub oldest_executing_ms: BTreeMap<&'static str, u64>,
    pub phases: BTreeMap<&'static str, usize>,
}
struct ActiveOperation {
    kind: IoOperation,
    created: Instant,
    started: OnceLock<Instant>,
    trace: IoTrace,
}
struct Counts {
    accepting: bool,
    operations: [usize; 9],
    pending: usize,
    operation_failures: u64,
    cancellation_failures: u64,
    stop_sent: bool,
    active: [Option<Arc<ActiveOperation>>; MAX_ACTIVE_OPERATIONS],
}
struct Registry {
    counts: Mutex<Counts>,
    changed: Notify,
    broken: AtomicBool,
}
impl Registry {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Counts>, Error> {
        self.counts.lock().map_err(|_| {
            self.broken.store(true, Ordering::Release);
            Error::WorkerCrashed
        })
    }
    fn operation(
        self: &Arc<Self>,
        counts: &mut Counts,
        kind: IoOperation,
    ) -> Result<OperationGuard, Error> {
        if kind as usize == IoOperation::Suggestion as usize
            && counts.operations[kind as usize] >= MAX_SUGGESTION_OPERATIONS
        {
            return Err(Error::Capacity);
        }
        let slot = counts
            .active
            .iter()
            .position(Option::is_none)
            .ok_or(Error::Capacity)?;
        let active = Arc::new(ActiveOperation {
            kind,
            created: Instant::now(),
            started: OnceLock::new(),
            trace: IoTrace::default(),
        });
        counts.active[slot] = Some(active.clone());
        counts.operations[kind as usize] += 1;
        Ok(OperationGuard {
            registry: self.clone(),
            kind,
            completed: false,
            slot,
            active,
        })
    }
}
struct OperationGuard {
    registry: Arc<Registry>,
    kind: IoOperation,
    completed: bool,
    slot: usize,
    active: Arc<ActiveOperation>,
}
impl OperationGuard {
    fn start(&self, phase: IoPhase) -> IoTrace {
        self.active.started.get_or_init(Instant::now);
        self.active.trace.set(phase);
        self.active.trace.clone()
    }
}
impl Drop for OperationGuard {
    fn drop(&mut self) {
        if let Ok(mut counts) = self.registry.lock() {
            if !counts.active[self.slot]
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &self.active))
            {
                self.registry.broken.store(true, Ordering::Release);
            } else {
                counts.active[self.slot] = None;
                counts.operations[self.kind as usize] -= 1;
                if !self.completed {
                    counts.operation_failures = counts.operation_failures.saturating_add(1);
                }
            }
        }
        self.registry.changed.notify_waiters();
    }
}
struct PendingCancel {
    registry: Arc<Registry>,
    _capacity: OwnedSemaphorePermit,
    required: bool,
    completed: bool,
}
impl Drop for PendingCancel {
    fn drop(&mut self) {
        if let Ok(mut counts) = self.registry.lock() {
            counts.pending -= 1;
            if self.required && !self.completed {
                counts.cancellation_failures = counts.cancellation_failures.saturating_add(1);
            }
        }
        self.registry.changed.notify_waiters();
    }
}
struct CancelTarget {
    tenant: TenantId,
    id: JobId,
}
struct CancelRequest {
    target: CancelTarget,
    pending: PendingCancel,
}
enum CancelMessage {
    Job(CancelRequest),
    Stop,
}

pub(crate) struct CancellationTicket {
    permit: Option<mpsc::OwnedPermit<CancelMessage>>,
    pending: Option<PendingCancel>,
    target: Option<CancelTarget>,
}
impl CancellationTicket {
    pub(crate) fn arm(&mut self, tenant: TenantId, id: JobId) {
        self.pending.as_mut().expect("ticket is reserved").required = true;
        self.target = Some(CancelTarget { tenant, id });
    }
    pub(crate) fn disarm(&mut self) {
        self.target = None;
        // Release the channel reservation before the registry can observe zero.
        drop(self.permit.take());
        if let Some(mut pending) = self.pending.take() {
            pending.completed = true;
            drop(pending);
        }
    }
}
impl Drop for CancellationTicket {
    fn drop(&mut self) {
        if let Some(target) = self.target.take() {
            let pending = self.pending.take().expect("armed ticket has capacity");
            let permit = self
                .permit
                .take()
                .expect("armed ticket has queue reservation");
            // The dedicated consumer owns the request/guard from this point.
            drop(permit.send(CancelMessage::Job(CancelRequest { target, pending })));
        } else {
            self.disarm();
        }
    }
}
/// A new enqueue remains owned until its caller accepts a job reference or a
/// terminal result. Reused enqueues never acquire implicit cancellation rights.
pub struct OwnedSubmission {
    job: Option<Enqueued>,
    ticket: Option<CancellationTicket>,
}
impl OwnedSubmission {
    pub(crate) fn new(job: Enqueued, mut ticket: CancellationTicket, tenant: TenantId) -> Self {
        if job.reused {
            ticket.disarm();
            Self {
                job: Some(job),
                ticket: None,
            }
        } else {
            ticket.arm(tenant, job.id.clone());
            Self {
                job: Some(job),
                ticket: Some(ticket),
            }
        }
    }
    pub fn job(&self) -> &Enqueued {
        self.job.as_ref().expect("owned submission is not consumed")
    }
    pub fn accept(mut self) -> Enqueued {
        if let Some(mut ticket) = self.ticket.take() {
            ticket.disarm();
        }
        self.job.take().expect("owned submission is not consumed")
    }
}

pub(crate) struct IoExecutor {
    registry: Arc<Registry>,
    slots: Arc<Semaphore>,
    cancellation_slots: Arc<Semaphore>,
    cancel_tx: mpsc::Sender<CancelMessage>,
    cancel_thread: Mutex<Option<thread::JoinHandle<()>>>,
    handle: Handle,
}
impl IoExecutor {
    pub(crate) fn spawn_suggestion<T: Send + 'static>(
        &self,
        work: impl std::future::Future<Output = T> + Send + 'static,
    ) -> Result<JoinHandle<T>, Error> {
        let mut counts = self.registry.lock()?;
        if !counts.accepting {
            return Err(Error::ShuttingDown);
        }
        let mut guard = self
            .registry
            .operation(&mut counts, IoOperation::Suggestion)?;
        Ok(self.handle.spawn(async move {
            guard.start(IoPhase::AsyncWait);
            let result = work.await;
            guard.completed = true;
            drop(guard);
            result
        }))
    }
    pub(crate) fn new(store: Arc<JobStore>) -> Result<Self, Error> {
        let registry = Arc::new(Registry {
            counts: Mutex::new(Counts {
                accepting: true,
                operations: [0; 9],
                pending: 0,
                operation_failures: 0,
                cancellation_failures: 0,
                stop_sent: false,
                active: std::array::from_fn(|_| None),
            }),
            changed: Notify::new(),
            broken: AtomicBool::new(false),
        });
        let (cancel_tx, mut receive) = mpsc::channel::<CancelMessage>(MAX_PENDING_CANCELLATIONS);
        let state = registry.clone();
        let cancel_thread =
            thread::Builder::new()
                .name("lomcp-cancel".into())
                .spawn(move || {
                    // No sender is held by this consumer. Last-sender drop drains the
                    // queue and then exits even when Runtime itself is dropped.
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        while let Some(message) = receive.blocking_recv() {
                            let CancelMessage::Job(mut request) = message else {
                                break;
                            };
                            let mut operation = {
                                let Ok(mut counts) = state.lock() else {
                                    break;
                                };
                                let Ok(operation) =
                                    state.operation(&mut counts, IoOperation::Cancellation)
                                else {
                                    state.broken.store(true, Ordering::Release);
                                    break;
                                };
                                operation
                            };
                            let trace = operation.start(IoPhase::Executing);
                            let scope = trace.install();
                            request.pending.completed = store
                                .cancel(&request.target.tenant, &request.target.id)
                                .is_ok();
                            operation.completed = true;
                            drop(scope);
                            drop(operation);
                            drop(request);
                        }
                    }));
                    if result.is_err() {
                        state.broken.store(true, Ordering::Release);
                    }
                    drop(receive);
                    drop(store);
                    state.changed.notify_waiters();
                })?;
        Ok(Self {
            registry,
            slots: Arc::new(Semaphore::new(MAX_BLOCKING_OPERATIONS)),
            cancellation_slots: Arc::new(Semaphore::new(MAX_PENDING_CANCELLATIONS)),
            cancel_tx,
            cancel_thread: Mutex::new(Some(cancel_thread)),
            handle: Handle::current(),
        })
    }
    pub(crate) fn reserve_cancellation(&self) -> Result<CancellationTicket, Error> {
        let mut counts = self.registry.lock()?;
        if !counts.accepting {
            return Err(Error::ShuttingDown);
        }
        let capacity = self
            .cancellation_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Capacity)?;
        let permit = self
            .cancel_tx
            .clone()
            .try_reserve_owned()
            .map_err(|_| Error::Capacity)?;
        counts.pending += 1;
        Ok(CancellationTicket {
            permit: Some(permit),
            pending: Some(PendingCancel {
                registry: self.registry.clone(),
                _capacity: capacity,
                required: false,
                completed: false,
            }),
            target: None,
        })
    }
    fn spawn<T: Send + 'static>(
        &self,
        permit: OwnedSemaphorePermit,
        mut guard: OperationGuard,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> JoinHandle<T> {
        self.handle.spawn_blocking(move || {
            let trace = guard.start(IoPhase::Executing);
            let scope = trace.install();
            let result = work();
            drop(scope);
            guard.completed = true;
            drop(guard);
            drop(permit);
            result
        })
    }
    pub(crate) async fn external<T: Send + 'static>(
        &self,
        kind: IoOperation,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Error> {
        let (permit, guard) = {
            let mut counts = self.registry.lock()?;
            if !counts.accepting {
                return Err(Error::ShuttingDown);
            }
            let permit = self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| Error::Capacity)?;
            (permit, self.registry.operation(&mut counts, kind)?)
        };
        self.spawn(permit, guard, work)
            .await
            .map_err(|_| Error::WorkerCrashed)
    }
    pub(crate) async fn internal<T: Send + 'static>(
        &self,
        kind: IoOperation,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Error> {
        let permit = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::ShuttingDown)?;
        let guard = {
            let mut counts = self.registry.lock()?;
            self.registry.operation(&mut counts, kind)?
        };
        self.spawn(permit, guard, work)
            .await
            .map_err(|_| Error::WorkerCrashed)
    }
    pub(crate) fn seal(&self) {
        if let Ok(mut counts) = self.registry.lock() {
            counts.accepting = false;
        }
        self.registry.changed.notify_waiters();
    }
    pub(crate) fn snapshot(&self) -> Option<IoSnapshot> {
        let counts = self.registry.counts.try_lock().ok()?;
        let operations = IoOperation::ALL
            .into_iter()
            .filter_map(|kind| {
                let count = counts.operations[kind as usize];
                (count > 0).then_some((kind.name(), count))
            })
            .collect::<BTreeMap<_, _>>();
        let now = Instant::now();
        let mut activity = IoActivitySnapshot::default();
        for active in counts.active.iter().flatten() {
            let name = active.kind.name();
            let (count, ages, since) = if let Some(started) = active.started.get() {
                *activity
                    .phases
                    .entry(active.trace.phase().name())
                    .or_insert(0) += 1;
                (
                    &mut activity.executing,
                    &mut activity.oldest_executing_ms,
                    *started,
                )
            } else {
                (
                    &mut activity.queued,
                    &mut activity.oldest_queued_ms,
                    active.created,
                )
            };
            *count.entry(name).or_insert(0) += 1;
            let age = now
                .saturating_duration_since(since)
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX);
            let oldest = ages.entry(name).or_insert(0);
            *oldest = (*oldest).max(age);
        }
        Some(IoSnapshot {
            schema_version: 2,
            accepting: counts.accepting,
            in_flight: counts.operations.iter().sum(),
            pending_cancellations: counts.pending,
            operation_failures: counts.operation_failures,
            cancellation_failures: counts.cancellation_failures,
            operations,
            activity,
        })
    }
    /// Only called after worker/maintenance producers have stopped. External
    /// producers were sealed before that drain, including ticket reservations.
    pub(crate) async fn finish(&self) -> Result<(), Error> {
        loop {
            let notified = self.registry.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let quiet = {
                let mut counts = self.registry.lock()?;
                let quiet = counts.operations.iter().all(|n| *n == 0) && counts.pending == 0;
                if quiet && !counts.stop_sent {
                    counts.stop_sent = true;
                    if self.cancel_tx.try_send(CancelMessage::Stop).is_err() {
                        self.registry.broken.store(true, Ordering::Release);
                    }
                }
                quiet
            };
            if quiet {
                break;
            }
            notified.await;
        }
        loop {
            let finished = self
                .cancel_thread
                .lock()
                .map_err(|_| Error::WorkerCrashed)?
                .as_ref()
                .is_none_or(thread::JoinHandle::is_finished);
            if finished {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        if let Some(thread) = self
            .cancel_thread
            .lock()
            .map_err(|_| Error::WorkerCrashed)?
            .take()
            && thread.join().is_err()
        {
            self.registry.broken.store(true, Ordering::Release);
        }
        let counts = self.registry.lock()?;
        if self.registry.broken.load(Ordering::Acquire)
            || counts.operation_failures > 0
            || counts.cancellation_failures > 0
        {
            Err(Error::WorkerCrashed)
        } else {
            Ok(())
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use lomcp_job_store::{
        CanonicalJson, JobState, Operation, StorePolicy, Submission, SystemClock,
    };
    use lomcp_workspace::{Digest, InboxName, Workspace};
    use std::sync::{
        Condvar,
        atomic::{AtomicUsize, Ordering},
    };
    struct Fixture {
        _temp: tempfile::TempDir,
        workspace: Arc<Workspace>,
        store: Arc<JobStore>,
        tenant: TenantId,
        digest: Digest,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let workspace = Arc::new(
                Workspace::open(&temp.path().canonicalize().unwrap().join("data")).unwrap(),
            );
            let store = Arc::new(
                JobStore::open(
                    workspace.clone(),
                    StorePolicy::default(),
                    Arc::new(SystemClock),
                )
                .unwrap(),
            );
            let tenant = TenantId::parse("io-test").unwrap();
            let digest = store
                .import_template(
                    &tenant,
                    &InboxName::parse("input.docx").unwrap(),
                    b"input",
                    100,
                )
                .unwrap();
            Self {
                _temp: temp,
                workspace,
                store,
                tenant,
                digest,
            }
        }
        fn request(&self, key: &str) -> Submission {
            Submission {
                tenant: self.tenant.clone(),
                operation: Operation::Fill,
                input_digest: self.digest.clone(),
                engine_revision: Digest::of(b"engine"),
                context: CanonicalJson::parse("{}").unwrap(),
                body: CanonicalJson::parse("{}").unwrap(),
                idempotency_key: Some(key.into()),
                reserve_bytes: 16,
                timeout_ms: 30000,
            }
        }
    }
    #[derive(Default)]
    struct Gate {
        open: Mutex<bool>,
        changed: Condvar,
    }
    impl Gate {
        fn wait(&self) {
            let mut open = self.open.lock().unwrap();
            while !*open {
                open = self.changed.wait(open).unwrap();
            }
        }
        fn release(&self) {
            *self.open.lock().unwrap() = true;
            self.changed.notify_all();
        }
    }
    struct Release(Arc<Gate>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    async fn until(mut predicate: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(3), async {
            while !predicate() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap();
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancellation_reservations_are_bounded_and_seal_is_final() {
        let f = Fixture::new();
        let io = IoExecutor::new(f.store.clone()).unwrap();
        let tickets = (0..MAX_PENDING_CANCELLATIONS)
            .map(|_| io.reserve_cancellation().unwrap())
            .collect::<Vec<_>>();
        assert!(matches!(io.reserve_cancellation(), Err(Error::Capacity)));
        assert_eq!(io.snapshot().unwrap().pending_cancellations, 64);
        io.seal();
        assert!(matches!(
            io.reserve_cancellation(),
            Err(Error::ShuttingDown)
        ));
        drop(tickets);
        io.finish().await.unwrap();
        assert_eq!(io.snapshot().unwrap().pending_cancellations, 0);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn saturated_dropped_queries_stay_counted_and_do_not_starve_cancellation() {
        let f = Fixture::new();
        let io = Arc::new(IoExecutor::new(f.store.clone()).unwrap());
        let job = f.store.enqueue(f.request("cancel-priority")).unwrap();
        let owned = OwnedSubmission::new(job, io.reserve_cancellation().unwrap(), f.tenant.clone());
        let id = owned.job().id.clone();
        let gate = Arc::new(Gate::default());
        let _release = Release(gate.clone());
        let started = Arc::new(AtomicUsize::new(0));
        let mut callers = Vec::new();
        for _ in 0..MAX_BLOCKING_OPERATIONS {
            let io = io.clone();
            let gate = gate.clone();
            let started = started.clone();
            callers.push(tokio::spawn(async move {
                io.external(IoOperation::Metadata, move || {
                    started.fetch_add(1, Ordering::Release);
                    gate.wait();
                })
                .await
            }));
        }
        until(|| started.load(Ordering::Acquire) == MAX_BLOCKING_OPERATIONS).await;
        for caller in callers {
            caller.abort();
            let _ = caller.await;
        }
        assert_eq!(io.snapshot().unwrap().in_flight, 32);
        assert!(matches!(
            io.external(IoOperation::Metadata, || ()).await,
            Err(Error::Capacity)
        ));
        drop(owned);
        until(|| f.store.status(&f.tenant, &id).unwrap().state == JobState::Cancelled).await;
        until(|| {
            io.snapshot()
                .is_some_and(|snapshot| snapshot.pending_cancellations == 0)
        })
        .await;
        assert_eq!(io.snapshot().unwrap().in_flight, 32);
        io.seal();
        {
            let finish = io.finish();
            tokio::pin!(finish);
            tokio::select! {result=&mut finish=>panic!("running IO cannot be drained: {result:?}"),_ = tokio::time::sleep(Duration::from_millis(20))=>()}
        }
        gate.release();
        io.finish().await.unwrap();
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_reused_receipt_cannot_cancel_the_original_job() {
        let f = Fixture::new();
        let io = IoExecutor::new(f.store.clone()).unwrap();
        let job = f.store.enqueue(f.request("shared-intent")).unwrap();
        let owned = OwnedSubmission::new(job, io.reserve_cancellation().unwrap(), f.tenant.clone());
        let id = owned.job().id.clone();
        let replay = f.store.enqueue(f.request("shared-intent")).unwrap();
        assert!(replay.reused);
        drop(OwnedSubmission::new(
            replay,
            io.reserve_cancellation().unwrap(),
            f.tenant.clone(),
        ));
        assert_eq!(io.snapshot().unwrap().pending_cancellations, 1);
        assert_eq!(
            f.store.status(&f.tenant, &id).unwrap().state,
            JobState::Queued
        );
        owned.accept();
        assert_eq!(io.snapshot().unwrap().pending_cancellations, 0);
        io.seal();
        io.finish().await.unwrap();
        assert_eq!(
            f.store.status(&f.tenant, &id).unwrap().state,
            JobState::Queued
        );
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn undelivered_enqueue_is_cancelled_even_after_metadata_seal() {
        let f = Fixture::new();
        let io = Arc::new(IoExecutor::new(f.store.clone()).unwrap());
        let gate = Arc::new(Gate::default());
        let _release = Release(gate.clone());
        let started = Arc::new(AtomicBool::new(false));
        let request = f.request("undelivered");
        let tenant = f.tenant.clone();
        let store = f.store.clone();
        let ticket = io.reserve_cancellation().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let caller = {
            let io = io.clone();
            let gate = gate.clone();
            let started = started.clone();
            tokio::spawn(async move {
                io.external(IoOperation::Admission, move || {
                    started.store(true, Ordering::Release);
                    gate.wait();
                    let job = store.enqueue(request).unwrap();
                    send.send(job.id.clone()).unwrap();
                    OwnedSubmission::new(job, ticket, tenant)
                })
                .await
            })
        };
        until(|| started.load(Ordering::Acquire)).await;
        caller.abort();
        let _ = caller.await;
        io.seal();
        gate.release();
        io.finish().await.unwrap();
        let id = receive.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            f.store.status(&f.tenant, &id).unwrap().state,
            JobState::Cancelled
        );
        let snapshot = io.snapshot().unwrap();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.pending_cancellations, 0);
    }
    #[tokio::test]
    async fn unobserved_blocking_panic_prevents_successful_drain() {
        let f = Fixture::new();
        let io = IoExecutor::new(f.store.clone()).unwrap();
        assert!(matches!(
            io.external(IoOperation::Metadata, || panic!("synthetic-private"))
                .await,
            Err(Error::WorkerCrashed)
        ));
        io.seal();
        assert!(io.finish().await.is_err());
        assert_eq!(io.snapshot().unwrap().operation_failures, 1);
    }
    #[tokio::test]
    async fn failed_implicit_cancellation_is_retained_after_drain() {
        let f = Fixture::new();
        let io = IoExecutor::new(f.store.clone()).unwrap();
        let job = f.store.enqueue(f.request("wrong-owner")).unwrap();
        let id = job.id.clone();
        // A failed tenant-scoped transaction must not count as delivered
        // cancellation, even when the queue and operation counts reach zero.
        drop(OwnedSubmission::new(
            job,
            io.reserve_cancellation().unwrap(),
            TenantId::parse("another-tenant").unwrap(),
        ));
        io.seal();
        assert!(io.finish().await.is_err());
        let snapshot = io.snapshot().unwrap();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.pending_cancellations, 0);
        assert_eq!(snapshot.cancellation_failures, 1);
        assert!(io.finish().await.is_err());
        assert_eq!(
            f.store.status(&f.tenant, &id).unwrap().state,
            JobState::Queued
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn actual_sqlite_contention_distinguishes_sql_wait_from_connection_mutex_wait() {
        let f = Fixture::new();
        let known = f.store.enqueue(f.request("known")).unwrap();
        let io = Arc::new(IoExecutor::new(f.store.clone()).unwrap());
        let held = rusqlite::Connection::open(f.workspace.database_path()).unwrap();
        held.execute_batch(include_str!(
            "../../../tests/fixtures/io-activity-hold-writer.sql"
        ))
        .unwrap();
        let writer = {
            let io = io.clone();
            let store = f.store.clone();
            let request = f.request("blocked-writer");
            tokio::spawn(async move {
                io.external(IoOperation::Admission, move || store.enqueue(request))
                    .await
            })
        };
        until(|| {
            io.snapshot()
                .is_some_and(|s| s.activity.phases.get("metadata_sql") == Some(&1))
        })
        .await;
        let reader = {
            let io = io.clone();
            let store = f.store.clone();
            let tenant = f.tenant.clone();
            tokio::spawn(async move {
                io.external(IoOperation::Metadata, move || {
                    store.status(&tenant, &known.id)
                })
                .await
            })
        };
        until(|| {
            io.snapshot()
                .is_some_and(|s| s.activity.phases.get("metadata_lock") == Some(&1))
        })
        .await;
        let snapshot = io.snapshot().unwrap();
        assert_eq!(snapshot.activity.phases.get("metadata_sql"), Some(&1));
        assert_eq!(snapshot.activity.executing.get("admission"), Some(&1));
        assert_eq!(snapshot.activity.executing.get("metadata_query"), Some(&1));
        assert!(
            !serde_json::to_string(&snapshot)
                .unwrap()
                .contains(f.tenant.as_str())
        );
        drop(held);
        writer.await.unwrap().unwrap().unwrap();
        reader.await.unwrap().unwrap().unwrap();
        io.seal();
        io.finish().await.unwrap();
        assert!(io.snapshot().unwrap().activity.phases.is_empty());
    }

    #[test]
    fn queued_blocking_work_is_observed_and_survives_a_dropped_caller() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let f = Fixture::new();
            let io = Arc::new(IoExecutor::new(f.store.clone()).unwrap());
            let gate = Arc::new(Gate::default());
            let _release = Release(gate.clone());
            let started = Arc::new(AtomicBool::new(false));
            let first = {
                let io = io.clone();
                let gate = gate.clone();
                let started = started.clone();
                tokio::spawn(async move {
                    io.external(IoOperation::Resource, move || {
                        started.store(true, Ordering::Release);
                        gate.wait();
                    })
                    .await
                })
            };
            until(|| started.load(Ordering::Acquire)).await;
            let completed = Arc::new(AtomicBool::new(false));
            let second = {
                let io = io.clone();
                let completed = completed.clone();
                tokio::spawn(async move {
                    io.external(IoOperation::Metadata, move || {
                        completed.store(true, Ordering::Release);
                    })
                    .await
                })
            };
            until(|| {
                io.snapshot()
                    .is_some_and(|s| s.activity.queued.get("metadata_query") == Some(&1))
            })
            .await;
            second.abort();
            let _ = second.await;
            tokio::time::sleep(Duration::from_millis(5)).await;
            let snapshot = io.snapshot().unwrap();
            assert_eq!(snapshot.activity.executing.get("resource_read"), Some(&1));
            assert!(snapshot.activity.oldest_queued_ms["metadata_query"] >= 1);
            assert!(!completed.load(Ordering::Acquire));
            gate.release();
            first.await.unwrap().unwrap();
            until(|| completed.load(Ordering::Acquire)).await;
            io.seal();
            io.finish().await.unwrap();
            assert_eq!(io.snapshot().unwrap().in_flight, 0);
        });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn suggestion_owner_capacity_is_bounded_and_snapshots_allow_more_than_33_actors() {
        let f = Fixture::new();
        let io = IoExecutor::new(f.store.clone()).unwrap();
        let completion = crate::Cancellation::default();
        let _release = crate::native::CancelOnDrop(completion.clone());
        let mut tasks = Vec::new();
        for _ in 0..MAX_SUGGESTION_OPERATIONS {
            let completion = completion.clone();
            tasks.push(
                io.spawn_suggestion(async move { completion.cancelled().await })
                    .unwrap(),
            );
        }
        assert!(matches!(
            io.spawn_suggestion(std::future::ready(())),
            Err(Error::Capacity)
        ));
        until(|| {
            io.snapshot()
                .is_some_and(|s| s.activity.executing.get("suggestion_execution") == Some(&256))
        })
        .await;
        let snapshot = io.snapshot().unwrap();
        assert_eq!(snapshot.in_flight, 256);
        assert_eq!(snapshot.activity.phases.get("async_wait"), Some(&256));
        assert!(serde_json::to_vec(&snapshot).unwrap().len() < 8192);
        completion.cancel();
        for task in tasks {
            task.await.unwrap();
        }
        io.seal();
        io.finish().await.unwrap();
        assert!(io.snapshot().unwrap().activity.phases.is_empty());
    }
}
