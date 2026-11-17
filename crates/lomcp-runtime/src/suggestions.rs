//! Trusted runtime seam. MCP remains disabled until cache/audit/provenance.
use crate::{
    Cancellation as Shutdown, Error,
    io::{IoExecutor, IoOperation},
};
use lomcp_job_store::{
    AuditBodyState, AuditMissingReason, AuditOutcome, AuditReceiptSource, FailureCode, JobStore,
    Lease, PrivateAuditEvaluation, PrivateAuditPolicy, PrivateAuditPrompt, PrivateAuditReceipt,
    PrivateReceiptMetadata, PrivateSuggestionCacheBinding, PrivateSuggestionCacheClaim,
    PrivateSuggestionCacheHit, PrivateSuggestionCacheProbe, SentSuggestionCall, Stage,
    SuggestionBudgetPolicy, SuggestionBudgetView, SuggestionCallRequest, SuggestionReservation,
    SuggestionUnknownReason, SuggestionUsage,
};
use lomcp_suggest::{
    Policy,
    accounting::{
        Accounting, AccountingFuture, AuditMode, AuditRecord, BudgetState, CacheProbe,
        ReceiptOutcome, UnknownReason,
    },
    plan::{CompletionRequest, Plan},
    provider::{Provider, Usage},
    receipt::{MissingReceiptReason, ReceiptBodyState, ReceiptSource},
    run::{self, CancelSignal, Cancellation, RunOutput},
};
use lomcp_workspace::Digest;
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};
use tokio::sync::Semaphore;

/// All fields are trusted embedding inputs, not an MCP request schema.
pub struct SuggestionExecution {
    pub lease: Lease,
    pub plan: Arc<Plan>,
    pub policy: Arc<Policy>,
    pub provider: Arc<dyn Provider>,
    pub budget: SuggestionBudgetPolicy,
    pub audit: PrivateAuditPolicy,
    pub cancel: Cancellation,
    pub timeout: Duration,
}
pub struct SuggestionPreview {
    pub output: RunOutput,
    pub budget: Option<SuggestionBudgetView>,
    pub execution_digest: Digest,
}
struct Signals {
    owner: Cancellation,
    user: Cancellation,
    shutdown: Shutdown,
}
impl CancelSignal for Signals {
    fn is_cancelled(&self) -> bool {
        self.owner.is_cancelled() || self.user.is_cancelled() || self.shutdown.is_cancelled()
    }
    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {
            tokio::select! {_=self.owner.cancelled()=>(),_=self.user.cancelled()=>(),_=self.shutdown.cancelled()=>()}
        })
    }
}
struct CancelOnDrop(Cancellation);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(crate) async fn execute(
    io: Arc<IoExecutor>,
    store: Arc<JobStore>,
    slots: Arc<Semaphore>,
    shutdown: Shutdown,
    mut request: SuggestionExecution,
) -> Result<SuggestionPreview, Error> {
    request.budget.validate()?;
    request.audit.validate()?;
    if request.plan.batches.len() > lomcp_suggest::MAX_BATCHES
        || request.plan.selected_contexts.len() > lomcp_suggest::MAX_TAGS
    {
        return Err(Error::InvalidInput);
    }
    if request.timeout.is_zero() || request.timeout > Duration::from_secs(300) {
        return Err(Error::InvalidInput);
    }
    let identity = request
        .provider
        .identity_digest()
        .ok_or(Error::InvalidInput)?;
    let identity = Digest::parse(identity).map_err(|_| Error::InvalidInput)?;
    request.budget.max_job_tokens = request.budget.max_job_tokens.min(request.plan.job_limit());
    let execution=Digest::of(serde_json::json!({"revision":"durable-run/v3","tenant":request.lease.tenant().as_str(),
        "input":request.lease.input_digest.as_str(),"engine":request.lease.engine_revision.as_str(),
        "plan":request.plan.identity_digest(),"provider":identity.as_str(),"policy":request.policy.identity_digest(),
        "component":lomcp_suggest::COMPONENT_BUILD_SHA256,"job_tokens":request.budget.max_job_tokens,
        "audit":{"retention_days":request.audit.retention_days,"global_bytes":request.audit.global_bytes,
        "tenant_bytes":request.audit.tenant_bytes,"job_bytes":request.audit.job_bytes,
        "global_rows":request.audit.global_rows,"tenant_rows":request.audit.tenant_rows},
        "cache":"private-claims/v1",
        "timeout_ms":request.timeout.as_millis()}).to_string().as_bytes());
    let permit = slots.try_acquire_owned().map_err(|_| Error::Capacity)?;
    let mut ticket = io.reserve_cancellation()?;
    ticket.arm(request.lease.tenant().clone(), request.lease.id().clone());
    let owner = Cancellation::default();
    let _cancel_on_drop = CancelOnDrop(owner.clone());
    let signals = Signals {
        owner,
        user: request.cancel.clone(),
        shutdown,
    };
    let wait = request.timeout + Duration::from_secs(5);
    let owned_io = io.clone();
    let task = io.spawn_suggestion(async move {
        let _permit = permit;
        let lease = request.lease.clone();
        let mut account = Journal {
            io: owned_io.clone(),
            store: store.clone(),
            lease: lease.clone(),
            policy: request.budget,
            audit: request.audit,
            execution: execution.clone(),
        };
        let result = {
            let work = run::preview_accounted(
                &request.plan,
                &request.policy,
                &*request.provider,
                &mut account,
                &signals,
                request.timeout,
            );
            tokio::pin!(work);
            tokio::select! {biased;
              result=&mut work=>result.map_err(Error::from),
              failure=renew(owned_io.clone(),store.clone(),lease.clone())=>{
                  signals.owner.cancel();
                  let _=work.await;
                  Err(failure.err().unwrap_or(Error::WorkerCrashed))
              },
            }
        };
        let must_close = match &result {
            Err(_) => true,
            Ok(out) => out.cancelled || out.timed_out,
        };
        if must_close {
            let target = lease.clone();
            let jobs = store.clone();
            let cancelled = result.as_ref().is_ok();
            owned_io
                .internal(IoOperation::WorkerMetadata, move || {
                    if cancelled {
                        jobs.cancel(target.tenant(), target.id()).map(|_| ())
                    } else {
                        jobs.fail(&target, FailureCode::SuggestionUncertain)
                            .map(|_| ())
                    }
                })
                .await??;
        }
        let budget = account.view().await?;
        let mut output = result?;
        if budget.as_ref().is_some_and(|b| b.preview_only) {
            output.require_budget_confirmation();
        }
        ticket.disarm();
        Ok(SuggestionPreview {
            output,
            budget,
            execution_digest: execution,
        })
    })?;
    match tokio::time::timeout(wait, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(Error::WorkerCrashed),
        Err(_) => Err(Error::Timeout),
    }
}
async fn renew(io: Arc<IoExecutor>, store: Arc<JobStore>, lease: Lease) -> Result<(), Error> {
    let period = Duration::from_millis(
        u64::try_from((store.policy().lease_ms / 3).clamp(25, 1000))
            .map_err(|_| Error::InvalidInput)?,
    );
    let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let store = store.clone();
        let lease = lease.clone();
        io.internal(IoOperation::WorkerMetadata, move || {
            store.heartbeat(&lease, Stage::Computing)
        })
        .await??;
    }
}

struct Journal {
    io: Arc<IoExecutor>,
    store: Arc<JobStore>,
    lease: Lease,
    policy: SuggestionBudgetPolicy,
    audit: PrivateAuditPolicy,
    execution: Digest,
}
impl Journal {
    async fn view(&self) -> Result<Option<SuggestionBudgetView>, Error> {
        let store = self.store.clone();
        let tenant = self.lease.tenant().clone();
        let job = self.lease.id().clone();
        self.io
            .internal(IoOperation::WorkerMetadata, move || {
                match store.suggestion_budget(&tenant, &job) {
                    Ok(view) => Ok(Some(view)),
                    Err(lomcp_job_store::Error::NotFound) => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .await?
            .map_err(Error::from)
    }
}
fn accounting(error: impl Into<Error>) -> lomcp_suggest::Error {
    match error.into() {
        Error::Store(lomcp_job_store::Error::SuggestionBudget) => lomcp_suggest::Error::Budget,
        _ => lomcp_suggest::Error::Accounting,
    }
}
impl Accounting for Journal {
    type Reserved = SuggestionReservation;
    type Sent = Arc<SentSuggestionCall>;
    type CacheClaim = PrivateSuggestionCacheClaim;
    type CacheHit = PrivateSuggestionCacheHit;
    fn audit_mode(&self) -> AuditMode {
        AuditMode::Required
    }
    fn require_preview(&mut self) -> AccountingFuture<'_, ()> {
        Box::pin(async move {
            let store = self.store.clone();
            let lease = self.lease.clone();
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.require_suggestion_preview(&lease)
                })
                .await
                .map_err(accounting)?
                .map_err(accounting)
        })
    }
    fn probe_cache<'a>(
        &'a mut self,
        batch: usize,
        request: &'a CompletionRequest,
    ) -> AccountingFuture<'a, CacheProbe<Self::CacheClaim, Self::CacheHit>> {
        Box::pin(async move {
            let store = self.store.clone();
            let lease = self.lease.clone();
            let request_digest = Digest::parse(request.identity_digest())
                .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let batch = u32::try_from(batch).map_err(|_| lomcp_suggest::Error::Accounting)?;
            let binding =
                PrivateSuggestionCacheBinding::new(self.execution.clone(), batch, request_digest)
                    .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let audit = self.audit;
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.probe_private_suggestion_cache(&lease, &binding, audit)
                })
                .await
                .map_err(accounting)?
                .map(|probe| match probe {
                    PrivateSuggestionCacheProbe::Hit(hit) => CacheProbe::Hit(hit),
                    PrivateSuggestionCacheProbe::Claimed(claim) => CacheProbe::Claimed(claim),
                    PrivateSuggestionCacheProbe::Pending { retry_after } => {
                        CacheProbe::Pending(retry_after)
                    }
                })
                .map_err(accounting)
        })
    }
    fn cached_response<'a>(&self, hit: &'a Self::CacheHit) -> &'a str {
        hit.decoded_response()
    }
    fn persist_cache_hit<'a>(
        &'a mut self,
        batch: usize,
        request: &'a CompletionRequest,
        hit: Self::CacheHit,
        evaluation: &'a [u8],
    ) -> AccountingFuture<'a, ()> {
        Box::pin(async move {
            let evaluation = PrivateAuditEvaluation::from_json(evaluation)
                .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let request_digest = Digest::parse(request.identity_digest())
                .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let batch = u32::try_from(batch).map_err(|_| lomcp_suggest::Error::Accounting)?;
            let store = self.store.clone();
            let lease = self.lease.clone();
            let binding =
                PrivateSuggestionCacheBinding::new(self.execution.clone(), batch, request_digest)
                    .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let audit = self.audit;
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.persist_private_suggestion_cache_hit(
                        &lease,
                        &binding,
                        audit,
                        &hit,
                        &evaluation,
                    )
                })
                .await
                .map_err(accounting)?
                .map_err(accounting)
        })
    }
    fn release_cache_claim<'a>(&'a mut self, claim: Self::CacheClaim) -> AccountingFuture<'a, ()> {
        Box::pin(async move {
            let store = self.store.clone();
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.release_private_suggestion_cache_claim(&claim)
                })
                .await
                .map_err(accounting)?
                .map_err(accounting)
        })
    }
    fn state(&mut self) -> AccountingFuture<'_, BudgetState> {
        Box::pin(async move {
            let view = self.view().await.map_err(accounting)?;
            Ok(view.map_or(
                BudgetState {
                    spent: 0,
                    remaining: self.policy.max_job_tokens.min(self.policy.daily_tokens),
                    preview_only: false,
                },
                |v| BudgetState {
                    spent: v.job_charged_tokens,
                    remaining: v.job_token_limit.saturating_sub(v.job_charged_tokens).min(
                        v.current_day_token_limit
                            .unwrap_or(self.policy.daily_tokens)
                            .saturating_sub(v.current_day_charged_tokens),
                    ),
                    preview_only: v.preview_only,
                },
            ))
        })
    }
    fn reserve<'a>(
        &'a mut self,
        batch: usize,
        attempt: usize,
        request: &'a CompletionRequest,
    ) -> AccountingFuture<'a, Self::Reserved> {
        Box::pin(async move {
            let prompt = request
                .audit_prompt()
                .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let prompt = PrivateAuditPrompt::from_semantic_json(prompt.bytes_for_audit())
                .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let call = SuggestionCallRequest {
                execution_digest: self.execution.clone(),
                request_digest: Digest::parse(request.identity_digest())
                    .map_err(|_| lomcp_suggest::Error::Accounting)?,
                batch: u32::try_from(batch).map_err(|_| lomcp_suggest::Error::Accounting)?,
                attempt: u32::try_from(attempt).map_err(|_| lomcp_suggest::Error::Accounting)?,
                reserved_tokens: request.reservation_tokens(),
            };
            let store = self.store.clone();
            let lease = self.lease.clone();
            let policy = self.policy;
            let audit = self.audit;
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.reserve_audited_suggestion_call(&lease, policy, call, audit, prompt)
                })
                .await
                .map_err(accounting)?
                .map_err(accounting)
        })
    }
    fn sent(&mut self, reservation: Self::Reserved) -> AccountingFuture<'_, Self::Sent> {
        Box::pin(async move {
            let store = self.store.clone();
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.mark_suggestion_sent(reservation)
                })
                .await
                .map_err(accounting)?
                .map(Arc::new)
                .map_err(accounting)
        })
    }
    fn release(&mut self, reservation: Self::Reserved) -> AccountingFuture<'_, ()> {
        Box::pin(async move {
            let store = self.store.clone();
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.release_suggestion_reservation(&reservation)
                })
                .await
                .map_err(accounting)?
                .map_err(accounting)
        })
    }
    fn settle<'a>(
        &'a mut self,
        call: &'a mut Self::Sent,
        usage: Usage,
    ) -> AccountingFuture<'a, bool> {
        Box::pin(async move {
            let store = self.store.clone();
            let call = call.clone();
            let tenant = self.lease.tenant().clone();
            let job = self.lease.id().clone();
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.settle_suggestion_call(
                        &call,
                        SuggestionUsage {
                            input_tokens: usage.input_tokens,
                            output_tokens: usage.output_tokens,
                        },
                    )?;
                    store
                        .suggestion_budget(&tenant, &job)
                        .map(|v| v.preview_only)
                })
                .await
                .map_err(accounting)?
                .map_err(accounting)
        })
    }
    fn unknown<'a>(
        &'a mut self,
        call: &'a mut Self::Sent,
        reason: UnknownReason,
    ) -> AccountingFuture<'a, ()> {
        Box::pin(async move {
            let store = self.store.clone();
            let call = call.clone();
            let reason = match reason {
                UnknownReason::Timeout => SuggestionUnknownReason::Timeout,
                UnknownReason::Cancelled => SuggestionUnknownReason::Cancelled,
                UnknownReason::Transport => SuggestionUnknownReason::Transport,
                UnknownReason::Protocol => SuggestionUnknownReason::Protocol,
                UnknownReason::OutputLimit => SuggestionUnknownReason::OutputLimit,
            };
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    store.mark_suggestion_unknown(&call, reason)
                })
                .await
                .map_err(accounting)?
                .map_err(accounting)
        })
    }
    fn persist_audit<'a>(
        &'a mut self,
        call: &'a mut Self::Sent,
        record: AuditRecord<'a>,
        cache_claim: Option<Self::CacheClaim>,
    ) -> AccountingFuture<'a, ()> {
        Box::pin(async move {
            let receipt = PrivateAuditReceipt::new(
                Digest::parse(record.receipt.request_digest())
                    .map_err(|_| lomcp_suggest::Error::Accounting)?,
                PrivateReceiptMetadata {
                    source: source(record.receipt.source()),
                    status: record.receipt.response_status(),
                    body_state: body_state(record.receipt.body_state()),
                    missing_reason: record.receipt.missing_reason().map(missing_reason),
                    outcome: receipt_outcome(record.outcome),
                },
                record.receipt.raw_body_for_audit(),
                record.decoded.map(str::as_bytes),
            )
            .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let evaluation = record
                .evaluation
                .map(PrivateAuditEvaluation::from_json)
                .transpose()
                .map_err(|_| lomcp_suggest::Error::Accounting)?;
            let store = self.store.clone();
            let call = call.clone();
            self.io
                .internal(IoOperation::WorkerMetadata, move || {
                    if let Some(claim) = cache_claim.as_ref() {
                        store.persist_private_suggestion_receipt_cached(
                            &call,
                            &receipt,
                            evaluation
                                .as_ref()
                                .ok_or(lomcp_job_store::Error::SuggestionConflict)?,
                            claim,
                        )
                    } else {
                        store.persist_private_suggestion_receipt(
                            &call,
                            &receipt,
                            evaluation.as_ref(),
                        )
                    }
                })
                .await
                .map_err(accounting)?
                .map_err(accounting)
        })
    }
}

fn source(value: ReceiptSource) -> AuditReceiptSource {
    match value {
        ReceiptSource::HttpJson => AuditReceiptSource::HttpJson,
        ReceiptSource::Unobserved => AuditReceiptSource::Unobserved,
    }
}
fn body_state(value: ReceiptBodyState) -> AuditBodyState {
    match value {
        ReceiptBodyState::Missing => AuditBodyState::Missing,
        ReceiptBodyState::Complete => AuditBodyState::Complete,
        ReceiptBodyState::Truncated => AuditBodyState::Truncated,
        ReceiptBodyState::Incomplete => AuditBodyState::Incomplete,
    }
}
fn missing_reason(value: MissingReceiptReason) -> AuditMissingReason {
    match value {
        MissingReceiptReason::AdapterUnobserved => AuditMissingReason::AdapterUnobserved,
        MissingReceiptReason::NotSent => AuditMissingReason::NotSent,
        MissingReceiptReason::NoResponse => AuditMissingReason::NoResponse,
        MissingReceiptReason::HttpStatus => AuditMissingReason::HttpStatus,
        MissingReceiptReason::ErrorEnvelope => AuditMissingReason::ErrorEnvelope,
        MissingReceiptReason::ContentType => AuditMissingReason::ContentType,
        MissingReceiptReason::DeclaredLength => AuditMissingReason::DeclaredLength,
        MissingReceiptReason::Interrupted => AuditMissingReason::Interrupted,
    }
}
fn receipt_outcome(value: ReceiptOutcome) -> AuditOutcome {
    match value {
        ReceiptOutcome::Success => AuditOutcome::Success,
        ReceiptOutcome::Configuration => AuditOutcome::Configuration,
        ReceiptOutcome::Authentication => AuditOutcome::Authentication,
        ReceiptOutcome::RateLimited => AuditOutcome::RateLimited,
        ReceiptOutcome::Unavailable => AuditOutcome::Unavailable,
        ReceiptOutcome::Transport => AuditOutcome::Transport,
        ReceiptOutcome::Timeout => AuditOutcome::Timeout,
        ReceiptOutcome::Rejected => AuditOutcome::Rejected,
        ReceiptOutcome::Refusal => AuditOutcome::Refusal,
        ReceiptOutcome::Truncated => AuditOutcome::Truncated,
        ReceiptOutcome::Protocol => AuditOutcome::Protocol,
        ReceiptOutcome::OutputLimit => AuditOutcome::OutputLimit,
        ReceiptOutcome::Budget => AuditOutcome::Budget,
        ReceiptOutcome::Cancelled => AuditOutcome::Cancelled,
    }
}

#[cfg(all(test, unix))]
mod tests;
