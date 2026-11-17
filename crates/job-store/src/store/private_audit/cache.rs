use super::receipt::{cached, evaluation_binding};
use super::*;
use crate::private_audit::{BLOB_METADATA, CLAIM_METADATA};
use std::time::Duration;

fn prune(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    tx.execute(
        include_str!("../../../sql/portable/audit_gc_cache.sql"),
        [now],
    )?;
    tx.execute(
        include_str!("../../../sql/portable/audit_gc_claims.sql"),
        [now],
    )?;
    Ok(())
}

fn pending_delay(expires_at: i64, now: i64) -> Duration {
    let remaining = u64::try_from(expires_at.saturating_sub(now)).unwrap_or(1);
    Duration::from_millis((remaining / 8).clamp(1, 250))
}

fn same_hit(a: &PrivateSuggestionCacheHit, b: &PrivateSuggestionCacheHit) -> bool {
    a.cache_digest == b.cache_digest
        && a.blob_id == b.blob_id
        && a.payload_digest == b.payload_digest
        && a.request_digest == b.request_digest
        && a.expires_at == b.expires_at
        && a.decoded.as_bytes() == b.decoded.as_bytes()
}

fn cache_digest(tenant: &TenantId, binding: &PrivateSuggestionCacheBinding) -> Digest {
    Digest::of(
        serde_json::json!({
            "revision": "private-suggestion-cache/v1",
            "tenant": tenant.as_str(),
            "execution": binding.execution_digest.as_str(),
            "batch": binding.batch,
            "request": binding.request_digest.as_str(),
        })
        .to_string()
        .as_bytes(),
    )
}

impl JobStore {
    /// Query a verified tenant-local response or acquire the sole durable claim
    /// before any token reservation/network admission.
    pub fn probe_private_suggestion_cache(
        &self,
        lease: &Lease,
        binding: &PrivateSuggestionCacheBinding,
        policy: PrivateAuditPolicy,
    ) -> Result<PrivateSuggestionCacheProbe, Error> {
        policy.validate()?;
        let cache_digest = cache_digest(&lease.tenant, binding);
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        fence(&tx, lease, &self.owner, now)?;
        prune(&tx, now)?;
        if let Some(hit) = cached(
            &tx,
            &lease.tenant,
            &cache_digest,
            &binding.request_digest,
            now,
        )? {
            ensure_session(
                self,
                &tx,
                lease,
                &binding.execution_digest,
                policy,
                (0, 0),
                now,
            )?;
            commit_transaction(tx)?;
            return Ok(PrivateSuggestionCacheProbe::Hit(hit));
        }
        let pending: Option<i64> = tx
            .query_row(
                include_str!("../../../sql/portable/audit_claim_lookup.sql"),
                params![lease.tenant.as_str(), cache_digest.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(expires_at) = pending {
            commit_transaction(tx)?;
            return Ok(PrivateSuggestionCacheProbe::Pending {
                retry_after: pending_delay(expires_at, now),
            });
        }
        ensure_session(
            self,
            &tx,
            lease,
            &binding.execution_digest,
            policy,
            (CLAIM_METADATA, 1),
            now,
        )?;
        let inserted = tx.execute(
            include_str!("../../../sql/portable/audit_claim_insert.sql"),
            params![
                cache_digest.as_str(),
                now,
                lease.tenant.as_str(),
                lease.id.as_str(),
                lease.attempt,
                lease.token,
                self.owner,
                now
            ],
        )?;
        if inserted != 1 {
            return Err(Error::StaleLease);
        }
        let claim = PrivateSuggestionCacheClaim {
            cache_digest,
            tenant: lease.tenant.clone(),
            job: lease.id.clone(),
            attempt: lease.attempt,
            token: lease.token.clone(),
            owner: self.owner.clone(),
        };
        commit_transaction(tx)?;
        Ok(PrivateSuggestionCacheProbe::Claimed(claim))
    }

    /// Release only the exact process-local claim. A missing row is an
    /// idempotent success; it may already have been removed by cancellation.
    pub fn release_private_suggestion_cache_claim(
        &self,
        claim: &PrivateSuggestionCacheClaim,
    ) -> Result<(), Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            include_str!("../../../sql/portable/audit_claim_delete.sql"),
            params![
                claim.tenant.as_str(),
                claim.cache_digest.as_str(),
                claim.job.as_str(),
                claim.attempt,
                claim.token,
                claim.owner
            ],
        )?;
        commit_transaction(tx)?;
        Ok(())
    }

    /// Persist a freshly recomputed policy evaluation for a verified hit. No
    /// llm_call is created and no token accounting changes in this transaction.
    pub fn persist_private_suggestion_cache_hit(
        &self,
        lease: &Lease,
        binding: &PrivateSuggestionCacheBinding,
        policy: PrivateAuditPolicy,
        hit: &PrivateSuggestionCacheHit,
        evaluated: &PrivateAuditEvaluation,
    ) -> Result<(), Error> {
        policy.validate()?;
        if hit.request_digest != binding.request_digest
            || hit.cache_digest != cache_digest(&lease.tenant, binding)
        {
            return Err(Error::Invalid("private cache hit"));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        fence(&tx, lease, &self.owner, now)?;
        prune(&tx, now)?;
        let session_expiry = ensure_session(
            self,
            &tx,
            lease,
            &binding.execution_digest,
            policy,
            (0, 0),
            now,
        )?;
        let current = cached(
            &tx,
            &lease.tenant,
            &hit.cache_digest,
            &binding.request_digest,
            now,
        )?
        .ok_or(Error::Expired)?;
        if !same_hit(hit, &current) {
            return Err(Error::SuggestionConflict);
        }
        let encoded = evaluated.encoded_for(&evaluation_binding(
            &lease.tenant,
            &lease.id,
            binding.batch,
            &hit.payload_digest,
        )?)?;
        let stored = BLOB_METADATA
            .checked_add(encoded.len() as u64)
            .ok_or(Error::Capacity)?;
        capacity(self, &tx, lease, policy, stored, 1)?;
        let expires_at = session_expiry.min(hit.expires_at);
        if expires_at <= now
            || tx.execute(
                include_str!("../../../sql/portable/audit_cache_ref_insert.sql"),
                params![
                    lease.id.as_str(),
                    lease.tenant.as_str(),
                    binding.batch,
                    hit.blob_id,
                    binding.request_digest.as_str(),
                    encoded.as_slice(),
                    to_i64(stored)?,
                    now,
                    expires_at
                ],
            )? != 1
        {
            return Err(Error::SuggestionConflict);
        }
        commit_transaction(tx)?;
        Ok(())
    }
}
