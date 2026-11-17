//! One authoritative account per execution, supplied by the embedding runtime.
use crate::{Error, plan::CompletionRequest, provider::Usage, receipt::PrivateReceipt};
use std::{future::Future, pin::Pin, time::Duration};

pub type AccountingFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;
#[derive(Clone, Copy)]
pub struct BudgetState {
    pub spent: u64,
    pub remaining: u64,
    pub preview_only: bool,
}
#[derive(Clone, Copy)]
pub enum UnknownReason {
    Timeout,
    Cancelled,
    Transport,
    Protocol,
    OutputLimit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuditMode {
    Disabled,
    Required,
}

pub enum CacheProbe<C, H> {
    Disabled,
    Hit(H),
    Claimed(C),
    Pending(Duration),
}

#[derive(Clone, Copy)]
pub enum ReceiptOutcome {
    Success,
    Configuration,
    Authentication,
    RateLimited,
    Unavailable,
    Transport,
    Timeout,
    Rejected,
    Refusal,
    Truncated,
    Protocol,
    OutputLimit,
    Budget,
    Cancelled,
}

/// Borrowed private inputs for one immutable attempt. Implementations must not
/// log or serialize this value through a public result path.
///
/// ```compile_fail
/// fn need<T: std::fmt::Debug>() {}
/// need::<lomcp_suggest::accounting::AuditRecord<'static>>();
/// ```
/// ```compile_fail
/// fn need<T: serde::Serialize>() {}
/// need::<lomcp_suggest::accounting::AuditRecord<'static>>();
/// ```
pub struct AuditRecord<'a> {
    pub receipt: &'a PrivateReceipt,
    pub outcome: ReceiptOutcome,
    pub decoded: Option<&'a str>,
    pub evaluation: Option<&'a [u8]>,
}

pub trait Accounting: Send {
    type Reserved: Send;
    type Sent: Send;
    type CacheClaim: Send;
    type CacheHit: Send;
    fn audit_mode(&self) -> AuditMode {
        AuditMode::Disabled
    }
    fn state(&mut self) -> AccountingFuture<'_, BudgetState>;
    fn probe_cache<'a>(
        &'a mut self,
        _: usize,
        _: &'a CompletionRequest,
    ) -> AccountingFuture<'a, CacheProbe<Self::CacheClaim, Self::CacheHit>> {
        Box::pin(async { Ok(CacheProbe::Disabled) })
    }
    fn cached_response<'a>(&self, _: &'a Self::CacheHit) -> &'a str {
        ""
    }
    fn persist_cache_hit<'a>(
        &'a mut self,
        _: usize,
        _: &'a CompletionRequest,
        _: Self::CacheHit,
        _: &'a [u8],
    ) -> AccountingFuture<'a, ()> {
        Box::pin(async { Err(Error::Accounting) })
    }
    fn release_cache_claim<'a>(&'a mut self, _: Self::CacheClaim) -> AccountingFuture<'a, ()> {
        Box::pin(async { Err(Error::Accounting) })
    }
    /// Tighten this job before returning suggestions. Anonymous component credit
    /// buckets retain per-run restrictions in RunOutput instead of poisoning
    /// unrelated jobs that reuse the same credit balance.
    fn require_preview(&mut self) -> AccountingFuture<'_, ()>;
    fn reserve<'a>(
        &'a mut self,
        batch: usize,
        attempt: usize,
        request: &'a CompletionRequest,
    ) -> AccountingFuture<'a, Self::Reserved>;
    fn sent(&mut self, reservation: Self::Reserved) -> AccountingFuture<'_, Self::Sent>;
    fn release(&mut self, reservation: Self::Reserved) -> AccountingFuture<'_, ()>;
    /// Return true when the receipt forces preview, including over-reservation.
    fn settle<'a>(
        &'a mut self,
        call: &'a mut Self::Sent,
        usage: Usage,
    ) -> AccountingFuture<'a, bool>;
    fn unknown<'a>(
        &'a mut self,
        call: &'a mut Self::Sent,
        reason: UnknownReason,
    ) -> AccountingFuture<'a, ()>;
    fn persist_audit<'a>(
        &'a mut self,
        _: &'a mut Self::Sent,
        _: AuditRecord<'a>,
        _: Option<Self::CacheClaim>,
    ) -> AccountingFuture<'a, ()> {
        Box::pin(async { Err(Error::Accounting) })
    }
}

/// Component/offline account only. Production uses the persistent adapter.
#[derive(Default)]
pub struct Budget {
    limit: u64,
    spent: u64,
}
impl Budget {
    pub fn new(limit: u64) -> Result<Self, Error> {
        if !(1..=10_000_000).contains(&limit) {
            return Err(Error::InvalidPolicy);
        }
        Ok(Self { limit, spent: 0 })
    }
    pub fn spent(&self) -> u64 {
        self.spent
    }
    pub fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.spent)
    }
}
pub struct MemoryReservation(u64);
pub struct MemoryCall {
    reserved: u64,
    receipt: Option<Usage>,
}
impl Accounting for Budget {
    type Reserved = MemoryReservation;
    type Sent = MemoryCall;
    type CacheClaim = ();
    type CacheHit = ();
    fn require_preview(&mut self) -> AccountingFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn state(&mut self) -> AccountingFuture<'_, BudgetState> {
        Box::pin(async {
            Ok(BudgetState {
                spent: self.spent,
                remaining: self.remaining(),
                preview_only: self.spent > self.limit,
            })
        })
    }
    fn reserve<'a>(
        &'a mut self,
        _: usize,
        _: usize,
        request: &'a CompletionRequest,
    ) -> AccountingFuture<'a, Self::Reserved> {
        Box::pin(async move {
            let tokens = request.reservation_tokens();
            if tokens == 0 || tokens > self.remaining() {
                return Err(Error::Budget);
            }
            self.spent = self.spent.checked_add(tokens).ok_or(Error::Accounting)?;
            Ok(MemoryReservation(tokens))
        })
    }
    fn sent(&mut self, reservation: Self::Reserved) -> AccountingFuture<'_, Self::Sent> {
        Box::pin(async move {
            Ok(MemoryCall {
                reserved: reservation.0,
                receipt: None,
            })
        })
    }
    fn release(&mut self, reservation: Self::Reserved) -> AccountingFuture<'_, ()> {
        Box::pin(async move {
            self.spent = self
                .spent
                .checked_sub(reservation.0)
                .ok_or(Error::Accounting)?;
            Ok(())
        })
    }
    fn settle<'a>(
        &'a mut self,
        call: &'a mut Self::Sent,
        usage: Usage,
    ) -> AccountingFuture<'a, bool> {
        Box::pin(async move {
            let total = usage.total().map_err(|_| Error::Accounting)?;
            if let Some(previous) = call.receipt {
                return if previous == usage {
                    Ok(total > call.reserved || self.spent > self.limit)
                } else {
                    Err(Error::Accounting)
                };
            }
            self.spent = self
                .spent
                .checked_sub(call.reserved)
                .and_then(|n| n.checked_add(total))
                .ok_or(Error::Accounting)?;
            call.receipt = Some(usage);
            Ok(total > call.reserved || self.spent > self.limit)
        })
    }
    fn unknown<'a>(
        &'a mut self,
        _: &'a mut Self::Sent,
        _: UnknownReason,
    ) -> AccountingFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}
