//! Shared Provider execution; the embedding runtime owns cancellation-safe accounting.
pub use crate::accounting::Budget;
use crate::{
    Error, Policy, Suggestion,
    accounting::{Accounting, AuditMode, AuditRecord, CacheProbe, ReceiptOutcome, UnknownReason},
    plan::Plan,
    provider::{Provider, ProviderError, Usage},
    receipt::{MissingReceiptReason, PrivateReceipt, ReceiptSource},
};
use serde::Serialize;
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};
use tokio::sync::watch;
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct Cancellation(Arc<watch::Sender<bool>>);
impl Default for Cancellation {
    fn default() -> Self {
        Self(Arc::new(watch::channel(false).0))
    }
}
impl Cancellation {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }
    pub async fn cancelled(&self) {
        let mut rx = self.0.subscribe();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }
}
pub trait CancelSignal: Send + Sync {
    fn is_cancelled(&self) -> bool;
    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}
impl CancelSignal for Cancellation {
    fn is_cancelled(&self) -> bool {
        self.is_cancelled()
    }
    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.cancelled())
    }
}
#[derive(Serialize)]
pub struct Attempt {
    pub batch: usize,
    pub attempt: usize,
    pub reservation: u64,
    pub usage: Option<Usage>,
    pub error: Option<ProviderError>,
}
pub struct RunOutput {
    pub suggestions: Vec<Suggestion>,
    pub attempts: Vec<Attempt>,
    pub skipped: Vec<crate::plan::Skipped>,
    pub cancelled: bool,
    pub timed_out: bool,
    pub force_preview_only: bool,
    pub cache_hits: u32,
    pub cache_waits: u32,
}
impl RunOutput {
    pub fn require_budget_confirmation(&mut self) {
        self.force_preview_only = true;
        for suggestion in &mut self.suggestions {
            if suggestion.automatic_eligible {
                suggestion.automatic_eligible = false;
                suggestion.confirmation_required = true;
                suggestion.reason = "TOKEN_BUDGET_CONFIRMATION".into();
            }
        }
    }
}
pub async fn preview(
    plan: &Plan,
    policy: &Policy,
    provider: &dyn Provider,
    budget: &mut Budget,
    cancel: &Cancellation,
    timeout: Duration,
) -> Result<RunOutput, Error> {
    preview_accounted(plan, policy, provider, budget, cancel, timeout).await
}
/// The runtime must retain ownership until this future drains. Cancellation
/// races only network/backoff; valid receipts always finish accounting first.
pub async fn preview_accounted<A: Accounting>(
    plan: &Plan,
    policy: &Policy,
    provider: &dyn Provider,
    budget: &mut A,
    cancel: &dyn CancelSignal,
    timeout: Duration,
) -> Result<RunOutput, Error> {
    if timeout.is_zero() || timeout > Duration::from_secs(300) {
        return Err(Error::InvalidInput);
    }
    let audited = budget.audit_mode() == AuditMode::Required;
    if audited && provider.receipt_source() != ReceiptSource::HttpJson {
        return Err(Error::InvalidInput);
    }
    let deadline = tokio::time::Instant::now() + timeout;
    let initial_spent = budget.state().await?.spent;
    let mut out = RunOutput {
        suggestions: Vec::new(),
        attempts: Vec::new(),
        skipped: plan.skipped.clone(),
        cancelled: false,
        timed_out: false,
        force_preview_only: false,
        cache_hits: 0,
        cache_waits: 0,
    };
    for (batch, request) in plan.batches.iter().enumerate() {
        let mut succeeded = false;
        let mut exhausted = false;
        let mut cache_claim = None;
        if audited {
            loop {
                if stopped(&mut out, cancel, deadline) {
                    break;
                }
                match budget.probe_cache(batch, request).await? {
                    CacheProbe::Disabled => break,
                    CacheProbe::Claimed(claim) => {
                        cache_claim = Some(claim);
                        break;
                    }
                    CacheProbe::Pending(delay) => {
                        out.cache_waits = out.cache_waits.saturating_add(1);
                        tokio::select! {biased;
                            _=cancel.cancelled()=>{out.cancelled=true;break},
                            _=tokio::time::sleep_until(deadline)=>{out.timed_out=true;break},
                            _=tokio::time::sleep(delay)=>(),
                        }
                    }
                    CacheProbe::Hit(hit) => {
                        let suggestions = policy
                            .evaluate_response(request, budget.cached_response(&hit))
                            .map_err(|_| Error::Accounting)?;
                        let evaluation = policy_evaluation(policy, &suggestions)?;
                        budget
                            .persist_cache_hit(batch, request, hit, evaluation.as_slice())
                            .await?;
                        out.cache_hits = out.cache_hits.saturating_add(1);
                        if !stopped(&mut out, cancel, deadline) {
                            out.suggestions.extend(suggestions);
                            succeeded = true;
                        }
                        break;
                    }
                }
            }
        }
        if succeeded || stopped(&mut out, cancel, deadline) {
            if !succeeded {
                let reason = if out.cancelled {
                    "CANCELLED"
                } else {
                    "TIMEOUT"
                };
                out.skipped
                    .extend(request.contexts().iter().map(|c| crate::plan::Skipped {
                        tag: c.tag.clone(),
                        reason: reason.into(),
                    }));
            }
            continue;
        }
        for attempt in 1..=3 {
            if stopped(&mut out, cancel, deadline) {
                break;
            }
            if out.force_preview_only {
                exhausted = true;
                break;
            }
            let state = budget.state().await?;
            let reservation = request.reservation_tokens();
            if state.preview_only
                || state.remaining < reservation
                || state
                    .spent
                    .saturating_sub(initial_spent)
                    .saturating_add(reservation)
                    > plan.job_limit
            {
                exhausted = true;
                break;
            }
            let reserved = match budget.reserve(batch, attempt, request).await {
                Ok(reserved) => reserved,
                Err(Error::Budget) => {
                    exhausted = true;
                    break;
                }
                Err(error) => return Err(error),
            };
            if stopped(&mut out, cancel, deadline) {
                budget.release(reserved).await?;
                break;
            }
            let mut sent = match budget.sent(reserved).await {
                Ok(sent) => sent,
                Err(Error::Budget) => {
                    exhausted = true;
                    break;
                }
                Err(error) => return Err(error),
            };
            let (result, provider_race_armed) = if stopped(&mut out, cancel, deadline) {
                (None, false)
            } else if audited {
                (
                    tokio::select! {biased;
                        _=cancel.cancelled()=>{out.cancelled=true;None},
                        _=tokio::time::sleep_until(deadline)=>{out.timed_out=true;None},
                        observation=provider.complete_observed(request)=>Some((observation.result,Some(observation.receipt))),
                    },
                    true,
                )
            } else {
                (
                    tokio::select! {biased;
                        _=cancel.cancelled()=>{out.cancelled=true;None},
                        _=tokio::time::sleep_until(deadline)=>{out.timed_out=true;None},
                        result=provider.complete(request)=>Some((result,None)),
                    },
                    true,
                )
            };
            let Some((result, receipt)) = result else {
                budget
                    .unknown(
                        &mut sent,
                        if out.cancelled {
                            UnknownReason::Cancelled
                        } else {
                            UnknownReason::Timeout
                        },
                    )
                    .await?;
                let interrupted = audited.then(|| {
                    PrivateReceipt::missing(
                        request,
                        ReceiptSource::HttpJson,
                        if provider_race_armed {
                            MissingReceiptReason::Interrupted
                        } else {
                            MissingReceiptReason::NotSent
                        },
                    )
                });
                persist_audit(
                    audited,
                    budget,
                    &mut sent,
                    AuditInput {
                        receipt: interrupted.as_ref(),
                        outcome: if out.cancelled {
                            ReceiptOutcome::Cancelled
                        } else {
                            ReceiptOutcome::Timeout
                        },
                        decoded: None,
                        evaluation: None,
                    },
                    None,
                )
                .await?;
                out.attempts.push(Attempt {
                    batch,
                    attempt,
                    reservation,
                    usage: None,
                    error: Some(ProviderError::Timeout),
                });
                break;
            };
            match result {
                Ok(response) => {
                    let usage = response.usage;
                    let invalid = usage.total().is_err();
                    if invalid {
                        budget.unknown(&mut sent, UnknownReason::Protocol).await?;
                        out.attempts.push(Attempt {
                            batch,
                            attempt,
                            reservation,
                            usage: None,
                            error: Some(ProviderError::Protocol),
                        });
                        persist_audit(
                            audited,
                            budget,
                            &mut sent,
                            AuditInput {
                                receipt: receipt.as_ref(),
                                outcome: ReceiptOutcome::Protocol,
                                decoded: Some(response.content()),
                                evaluation: None,
                            },
                            None,
                        )
                        .await?;
                        out.force_preview_only = true;
                        break;
                    }
                    let mut overage = budget.settle(&mut sent, usage).await?;
                    overage |= usage.output_tokens > u64::from(request.output_limit());
                    out.attempts.push(Attempt {
                        batch,
                        attempt,
                        reservation,
                        usage: Some(usage),
                        error: if overage {
                            Some(ProviderError::Budget)
                        } else {
                            None
                        },
                    });
                    if overage {
                        persist_audit(
                            audited,
                            budget,
                            &mut sent,
                            AuditInput {
                                receipt: receipt.as_ref(),
                                outcome: ReceiptOutcome::Budget,
                                decoded: Some(response.content()),
                                evaluation: None,
                            },
                            None,
                        )
                        .await?;
                        out.force_preview_only = true;
                        break;
                    }
                    match policy.evaluate_response(request, response.content()) {
                        Ok(suggestions) => {
                            let evaluation = policy_evaluation(policy, &suggestions)?;
                            persist_audit(
                                audited,
                                budget,
                                &mut sent,
                                AuditInput {
                                    receipt: receipt.as_ref(),
                                    outcome: ReceiptOutcome::Success,
                                    decoded: Some(response.content()),
                                    evaluation: Some(evaluation.as_slice()),
                                },
                                cache_claim.take(),
                            )
                            .await?;
                            if stopped(&mut out, cancel, deadline) {
                                break;
                            }
                            out.suggestions.extend(suggestions);
                            succeeded = true;
                        }
                        Err(_) => {
                            persist_audit(
                                audited,
                                budget,
                                &mut sent,
                                AuditInput {
                                    receipt: receipt.as_ref(),
                                    outcome: ReceiptOutcome::Protocol,
                                    decoded: Some(response.content()),
                                    evaluation: None,
                                },
                                None,
                            )
                            .await?;
                            if stopped(&mut out, cancel, deadline) {
                                break;
                            }
                            out.skipped.extend(request.contexts().iter().map(|c| {
                                crate::plan::Skipped {
                                    tag: c.tag.clone(),
                                    reason: "INVALID_MODEL_OUTPUT".into(),
                                }
                            }));
                        }
                    }
                    break;
                }
                Err(failure) => {
                    let malformed_usage = failure
                        .observed_usage
                        .is_some_and(|usage| usage.total().is_err());
                    let error = if malformed_usage {
                        ProviderError::Protocol
                    } else {
                        failure.code
                    };
                    let known = failure.observed_usage.filter(|usage| usage.total().is_ok());
                    out.force_preview_only |= malformed_usage
                        || error == ProviderError::Budget
                        || known.is_some_and(|usage| {
                            usage.output_tokens > u64::from(request.output_limit())
                        });
                    if let Some(usage) = known {
                        out.force_preview_only |= budget.settle(&mut sent, usage).await?;
                    } else {
                        budget
                            .unknown(
                                &mut sent,
                                match error {
                                    ProviderError::Timeout => UnknownReason::Timeout,
                                    ProviderError::Protocol => UnknownReason::Protocol,
                                    ProviderError::OutputLimit => UnknownReason::OutputLimit,
                                    _ => UnknownReason::Transport,
                                },
                            )
                            .await?;
                    }
                    out.attempts.push(Attempt {
                        batch,
                        attempt,
                        reservation,
                        usage: known,
                        error: Some(error),
                    });
                    persist_audit(
                        audited,
                        budget,
                        &mut sent,
                        AuditInput {
                            receipt: receipt.as_ref(),
                            outcome: outcome(error),
                            decoded: None,
                            evaluation: None,
                        },
                        None,
                    )
                    .await?;
                    if stopped(&mut out, cancel, deadline) {
                        break;
                    }
                    if !failure.retryable() || attempt == 3 || out.force_preview_only {
                        break;
                    }
                    let delay = failure
                        .retry_after
                        .unwrap_or(Duration::from_millis(100 * (1 << (attempt - 1))));
                    if tokio::time::Instant::now() + delay >= deadline {
                        out.timed_out = true;
                        break;
                    }
                    tokio::select! {biased;
                        _=cancel.cancelled()=>{out.cancelled=true;break},
                        _=tokio::time::sleep_until(deadline)=>{out.timed_out=true;break},
                        _=tokio::time::sleep(delay)=>(),
                    };
                }
            }
        }
        if !succeeded && let Some(claim) = cache_claim.take() {
            budget.release_cache_claim(claim).await?;
        }
        out.force_preview_only |= exhausted;
        if !succeeded
            && !out
                .skipped
                .iter()
                .any(|s| request.contexts().iter().any(|c| c.tag == s.tag))
        {
            let reason = if out.cancelled {
                "CANCELLED"
            } else if out.timed_out {
                "TIMEOUT"
            } else if exhausted {
                "JOB_BUDGET"
            } else {
                "PROVIDER_FAILED"
            };
            out.skipped
                .extend(request.contexts().iter().map(|c| crate::plan::Skipped {
                    tag: c.tag.clone(),
                    reason: reason.into(),
                }));
        }
    }
    let state = budget.state().await?;
    stopped(&mut out, cancel, deadline);
    if out.skipped.iter().any(|s| s.reason == "JOB_BUDGET")
        || state.preview_only
        || state.spent.saturating_sub(initial_spent) > plan.job_limit
        || out.force_preview_only
    {
        budget.require_preview().await?;
        out.require_budget_confirmation();
    }
    Ok(out)
}

struct AuditInput<'a> {
    receipt: Option<&'a PrivateReceipt>,
    outcome: ReceiptOutcome,
    decoded: Option<&'a str>,
    evaluation: Option<&'a [u8]>,
}

async fn persist_audit<A: Accounting>(
    enabled: bool,
    accounting: &mut A,
    call: &mut A::Sent,
    input: AuditInput<'_>,
    cache_claim: Option<A::CacheClaim>,
) -> Result<(), Error> {
    if !enabled {
        return Ok(());
    }
    accounting
        .persist_audit(
            call,
            AuditRecord {
                receipt: input.receipt.ok_or(Error::Accounting)?,
                outcome: input.outcome,
                decoded: input.decoded,
                evaluation: input.evaluation,
            },
            cache_claim,
        )
        .await
}

fn policy_evaluation(
    policy: &Policy,
    suggestions: &[Suggestion],
) -> Result<Zeroizing<Vec<u8>>, Error> {
    Ok(Zeroizing::new(
        serde_json::to_vec(&serde_json::json!({
            "schema": "suggestion-policy-evaluation/v1",
            "policy_revision": crate::POLICY_REVISION,
            "policy_sha256": policy.identity_digest(),
            "component_sha256": crate::COMPONENT_BUILD_SHA256,
            "suggestions": suggestions,
        }))
        .map_err(|_| Error::Accounting)?,
    ))
}

fn outcome(error: ProviderError) -> ReceiptOutcome {
    match error {
        ProviderError::Configuration => ReceiptOutcome::Configuration,
        ProviderError::Authentication => ReceiptOutcome::Authentication,
        ProviderError::RateLimited => ReceiptOutcome::RateLimited,
        ProviderError::Unavailable => ReceiptOutcome::Unavailable,
        ProviderError::Transport => ReceiptOutcome::Transport,
        ProviderError::Timeout => ReceiptOutcome::Timeout,
        ProviderError::Rejected => ReceiptOutcome::Rejected,
        ProviderError::Refusal => ReceiptOutcome::Refusal,
        ProviderError::Truncated => ReceiptOutcome::Truncated,
        ProviderError::Protocol => ReceiptOutcome::Protocol,
        ProviderError::OutputLimit => ReceiptOutcome::OutputLimit,
        ProviderError::Budget => ReceiptOutcome::Budget,
    }
}

fn stopped(out: &mut RunOutput, cancel: &dyn CancelSignal, deadline: tokio::time::Instant) -> bool {
    if cancel.is_cancelled() {
        out.cancelled = true;
    }
    if tokio::time::Instant::now() >= deadline {
        out.timed_out = true;
    }
    out.cancelled || out.timed_out
}
