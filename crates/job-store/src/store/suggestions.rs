use super::*;
use crate::suggestions::CallIdentity;

const DAY_MS: i64 = 86_400_000;

impl JobStore {
    /// Tighten an existing suggestion job after a protocol/output policy
    /// violation. No paid call or ledger row is invented for zero-network work.
    pub fn require_suggestion_preview(&self, lease: &Lease) -> Result<(), Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        fence(&tx, lease, &self.owner, now)?;
        if tx.execute("UPDATE llm_jobs SET preview_only=1,updated_at=?1 WHERE job_id=?2 AND tenant=?3 AND preview_only=0",
            params![now,lease.id.as_str(),lease.tenant.as_str()])? > 0 {
            audit(&tx,&lease.tenant,&lease.id,"llm_preview_only",None,now)?;
        }
        commit_transaction(tx)?;
        Ok(())
    }
    /// The caller supplies trusted operator policy, never MCP-controlled limits.
    pub fn reserve_suggestion_call(
        &self,
        lease: &Lease,
        policy: SuggestionBudgetPolicy,
        request: SuggestionCallRequest,
    ) -> Result<SuggestionReservation, Error> {
        self.reserve_suggestion_call_inner(lease, policy, request, None)
    }
    pub fn reserve_audited_suggestion_call(
        &self,
        lease: &Lease,
        policy: SuggestionBudgetPolicy,
        request: SuggestionCallRequest,
        audit_policy: PrivateAuditPolicy,
        prompt: PrivateAuditPrompt,
    ) -> Result<SuggestionReservation, Error> {
        audit_policy.validate()?;
        if prompt.request_digest() != &request.request_digest {
            return Err(Error::SuggestionConflict);
        }
        self.reserve_suggestion_call_inner(lease, policy, request, Some((audit_policy, prompt)))
    }
    fn reserve_suggestion_call_inner(
        &self,
        lease: &Lease,
        policy: SuggestionBudgetPolicy,
        request: SuggestionCallRequest,
        private: Option<(PrivateAuditPolicy, PrivateAuditPrompt)>,
    ) -> Result<SuggestionReservation, Error> {
        policy.validate()?;
        if request.batch > 63
            || !(1..=3).contains(&request.attempt)
            || !(1..=32768).contains(&request.reserved_tokens)
        {
            return Err(Error::Invalid("suggestion reservation"));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let day = now / DAY_MS;
        fence(&tx, lease, &self.owner, now)?;
        if private.is_none() && super::private_audit::required(&tx, &lease.id, &lease.tenant)? {
            return Err(Error::SuggestionConflict);
        }
        let job: Option<(String,u64,u64,bool)> = tx.query_row(
            "SELECT execution_digest,token_limit,charged,preview_only FROM llm_jobs WHERE job_id=?1 AND tenant=?2",
            params![lease.id.as_str(),lease.tenant.as_str()],
            |r| Ok((r.get(0)?,tokens(r,1)?,tokens(r,2)?,r.get(3)?))).optional()?;
        if let Some((digest, limit, _, _)) = &job
            && (digest != request.execution_digest.as_str() || *limit != policy.max_job_tokens)
        {
            return Err(Error::SuggestionConflict);
        }
        let daily: Option<(u64, u64, bool)> = tx
            .query_row(
                "SELECT token_limit,charged,over_budget FROM llm_days WHERE tenant=?1 AND day=?2",
                params![lease.tenant.as_str(), day],
                |r| Ok((tokens(r, 0)?, tokens(r, 1)?, r.get(2)?)),
            )
            .optional()?;
        if daily.is_some_and(|(limit, _, _)| limit != policy.daily_tokens) {
            return Err(Error::PolicyMismatch);
        }
        let previous: Option<(u32,String,String)> = tx.query_row(
            "SELECT attempt,request_digest,state FROM llm_calls WHERE job_id=?1 AND lease_token=?2 AND batch=?3 ORDER BY attempt DESC LIMIT 1",
            params![lease.id.as_str(),lease.token,request.batch], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        match previous {
            None if request.attempt == 1 => (),
            Some((attempt, digest, state))
                if request.attempt == attempt + 1
                    && digest == request.request_digest.as_str()
                    && matches!(state.as_str(), "settled" | "unknown" | "released") => {}
            _ => return Err(Error::SuggestionConflict),
        }
        let job_charged = job.as_ref().map_or(0, |j| j.2);
        let day_charged = daily.map_or(0, |d| d.1);
        if job.as_ref().is_some_and(|j| j.3)
            || daily.is_some_and(|d| d.2)
            || (job.is_some() && preview_only(&tx, &lease.id)?)
            || add(job_charged, request.reserved_tokens)? > policy.max_job_tokens
            || add(day_charged, request.reserved_tokens)? > policy.daily_tokens
        {
            return Err(Error::SuggestionBudget);
        }
        let (global, tenant): (u32, u32) = tx.query_row(
            include_str!("../../sql/portable/call_counts.sql"),
            [lease.tenant.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (jobs, days): (u32, u32) = tx.query_row(
            "SELECT (SELECT count(*) FROM llm_jobs),(SELECT count(*) FROM llm_days)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if global >= policy.max_retained_calls_global
            || tenant >= policy.max_retained_calls_per_tenant
            || (job.is_none() && jobs >= 100_000)
            || (daily.is_none() && days >= 100_000)
        {
            return Err(Error::Capacity);
        }
        let metadata =
            4096 + if job.is_none() { 1024 } else { 0 } + if daily.is_none() { 512 } else { 0 };
        storage_capacity(&tx, &self.policy, &lease.tenant, metadata)?;
        if job.is_none() {
            tx.execute(
                "INSERT INTO llm_jobs VALUES(?1,?2,?3,?4,0,0,0,?5,?5)",
                params![
                    lease.id.as_str(),
                    lease.tenant.as_str(),
                    request.execution_digest.as_str(),
                    to_i64(policy.max_job_tokens)?,
                    now
                ],
            )?;
        }
        if daily.is_none() {
            tx.execute(
                "INSERT INTO llm_days VALUES(?1,?2,?3,0,0,?4,?4)",
                params![
                    lease.tenant.as_str(),
                    day,
                    to_i64(policy.daily_tokens)?,
                    now
                ],
            )?;
        }
        let id = format!(
            "llm_{}",
            self.next_id()?
                .as_str()
                .strip_prefix("job_")
                .ok_or(Error::Corrupt)?
        );
        tx.execute("INSERT INTO llm_calls(id,tenant,job_id,job_attempt,lease_token,owner,batch,attempt,request_digest,day,reserved,charged,state,created_at,updated_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11,'reserved',?12,?12)",
            params![id,lease.tenant.as_str(),lease.id.as_str(),lease.attempt,lease.token,self.owner,request.batch,request.attempt,
                request.request_digest.as_str(),day,to_i64(request.reserved_tokens)?,now])?;
        update_charge(
            &tx,
            &lease.tenant,
            &lease.id,
            day,
            0,
            request.reserved_tokens,
            now,
        )?;
        if let Some((audit_policy, prompt)) = &private {
            super::private_audit::reserve(
                self,
                &tx,
                lease,
                &request,
                (*audit_policy, prompt),
                &id,
                now,
            )?;
        }
        audit(&tx, &lease.tenant, &lease.id, "llm_reserved", None, now)?;
        commit_transaction(tx)?;
        Ok(SuggestionReservation(CallIdentity {
            audit_required: private.is_some(),
            id,
            tenant: lease.tenant.clone(),
            job: lease.id.clone(),
            attempt: lease.attempt,
            token: lease.token.clone(),
            owner: self.owner.clone(),
        }))
    }

    /// Commit network admission before invoking the Provider. An error means
    /// the caller must not send, including when the commit outcome is unknown.
    pub fn mark_suggestion_sent(
        &self,
        reservation: SuggestionReservation,
    ) -> Result<SentSuggestionCall, Error> {
        let call = reservation.0;
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let row = self.call_row(&tx, &call)?;
        if row.state != "reserved" || row.day != now / DAY_MS {
            return Err(Error::SuggestionConflict);
        }
        let valid: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE id=?1 AND tenant=?2 AND lease_token=?3 AND owner=?4 AND state='running' AND lease_until>?5)",
            params![call.job.as_str(),call.tenant.as_str(),call.token,self.owner,now], |r| r.get(0))?;
        if !valid {
            return Err(Error::StaleLease);
        }
        super::private_audit::authorize_send(&tx, &call, now)?;
        if preview_only(&tx, &call.job)? {
            // Admission was denied before network permission. The consumed
            // handle cannot be returned, so release atomically before reporting
            // the budget refusal; uncertain commits still prohibit sending.
            release(&tx, &call, &row, now)?;
            commit_transaction(tx)?;
            return Err(Error::SuggestionBudget);
        }
        tx.execute(
            "UPDATE llm_calls SET state='sent',sent_at=?1,updated_at=?1 WHERE id=?2",
            params![now, call.id],
        )?;
        tx.execute(
            "UPDATE llm_jobs SET network_seen=1,updated_at=?1 WHERE job_id=?2",
            params![now, call.job.as_str()],
        )?;
        audit(&tx, &call.tenant, &call.job, "llm_sent", None, now)?;
        commit_transaction(tx)?;
        Ok(SentSuggestionCall(call))
    }

    pub fn release_suggestion_reservation(
        &self,
        reservation: &SuggestionReservation,
    ) -> Result<(), Error> {
        let call = &reservation.0;
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let row = self.call_row(&tx, call)?;
        if row.state == "released" {
            return Ok(());
        }
        if row.state != "reserved" {
            return Err(Error::SuggestionConflict);
        }
        release(&tx, call, &row, now)?;
        commit_transaction(tx)?;
        Ok(())
    }

    /// Late receipts may account cost after cancellation, but never revive the
    /// lease. Only the process that admitted this call can settle its handle.
    pub fn settle_suggestion_call(
        &self,
        call: &SentSuggestionCall,
        usage: SuggestionUsage,
    ) -> Result<(), Error> {
        let total = usage.total()?;
        let call = &call.0;
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let row = self.call_row(&tx, call)?;
        if row.state == "settled" {
            return if row.usage == Some(usage) {
                Ok(())
            } else {
                Err(Error::SuggestionConflict)
            };
        }
        if !matches!(row.state.as_str(), "sent" | "unknown") {
            return Err(Error::SuggestionConflict);
        }
        update_charge(
            &tx,
            &call.tenant,
            &call.job,
            row.day,
            row.charged,
            total,
            now,
        )?;
        tx.execute("UPDATE llm_calls SET state='settled',charged=?1,input_tokens=?2,output_tokens=?3,unknown_reason=NULL,updated_at=?4 WHERE id=?5",
            params![to_i64(total)?,to_i64(usage.input_tokens)?,to_i64(usage.output_tokens)?,now,call.id])?;
        if total > row.reserved {
            tx.execute(
                "UPDATE llm_jobs SET preview_only=1 WHERE job_id=?1",
                [call.job.as_str()],
            )?;
        }
        audit(&tx, &call.tenant, &call.job, "llm_settled", None, now)?;
        commit_transaction(tx)?;
        Ok(())
    }

    pub fn mark_suggestion_unknown(
        &self,
        call: &SentSuggestionCall,
        reason: SuggestionUnknownReason,
    ) -> Result<(), Error> {
        let call = &call.0;
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let row = self.call_row(&tx, call)?;
        if matches!(row.state.as_str(), "unknown" | "settled") {
            return Ok(());
        }
        if row.state != "sent" {
            return Err(Error::SuggestionConflict);
        }
        tx.execute(
            "UPDATE llm_calls SET state='unknown',unknown_reason=?1,updated_at=?2 WHERE id=?3",
            params![reason.as_str(), now, call.id],
        )?;
        audit(&tx, &call.tenant, &call.job, "llm_unknown", None, now)?;
        commit_transaction(tx)?;
        Ok(())
    }

    pub fn suggestion_budget(
        &self,
        tenant: &TenantId,
        job: &JobId,
    ) -> Result<SuggestionBudgetView, Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let day = self.now()? / DAY_MS;
        let (charged,limit,seen): (u64,u64,bool) = tx.query_row(
            "SELECT charged,token_limit,network_seen FROM llm_jobs WHERE tenant=?1 AND job_id=?2",
            params![tenant.as_str(),job.as_str()], |r| Ok((tokens(r,0)?,tokens(r,1)?,r.get(2)?))).optional()?.ok_or(Error::NotFound)?;
        let daily: Option<(u64, u64)> = tx
            .query_row(
                "SELECT charged,token_limit FROM llm_days WHERE tenant=?1 AND day=?2",
                params![tenant.as_str(), day],
                |r| Ok((tokens(r, 0)?, tokens(r, 1)?)),
            )
            .optional()?;
        let (pending, unknown): (u32, u32) = tx.query_row(
            include_str!("../../sql/portable/call_states.sql"),
            [job.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(SuggestionBudgetView {
            job_charged_tokens: charged,
            job_token_limit: limit,
            current_day_charged_tokens: daily.map_or(0, |d| d.0),
            current_day_token_limit: daily.map(|d| d.1),
            preview_only: preview_only(&tx, job)?,
            network_seen: seen,
            pending_calls: pending,
            unknown_calls: unknown,
        })
    }

    pub(super) fn audit_settlement(
        &self,
        tx: &Transaction<'_>,
        call: &CallIdentity,
    ) -> Result<bool, Error> {
        let row = self.call_row(tx, call)?;
        match row.state.as_str() {
            "settled" => Ok(true),
            "unknown" => Ok(false),
            _ => Err(Error::SuggestionConflict),
        }
    }

    fn call_row(&self, tx: &Transaction<'_>, call: &CallIdentity) -> Result<CallRow, Error> {
        if call.owner != self.owner {
            return Err(Error::StaleLease);
        }
        tx.query_row("SELECT state,day,reserved,charged,input_tokens,output_tokens FROM llm_calls WHERE id=?1 AND tenant=?2 AND job_id=?3 AND lease_token=?4 AND owner=?5",
            params![call.id,call.tenant.as_str(),call.job.as_str(),call.token,self.owner], |r| {
                let input = optional_tokens(r,4)?;
                let output = optional_tokens(r,5)?;
                Ok(CallRow { state:r.get(0)?,day:r.get(1)?,reserved:tokens(r,2)?,charged:tokens(r,3)?,
                    usage: input.zip(output).map(|(input_tokens,output_tokens)| SuggestionUsage{input_tokens,output_tokens}) })
            }).optional()?.ok_or(Error::SuggestionConflict)
    }
}

struct CallRow {
    state: String,
    day: i64,
    reserved: u64,
    charged: u64,
    usage: Option<SuggestionUsage>,
}

pub(super) fn tokens(row: &DatabaseRow<'_>, column: usize) -> Result<u64, DbError> {
    let value = row.get::<_, i64>(column)?;
    u64::try_from(value).map_err(|_| DbError::integral_value_out_of_range())
}
fn optional_tokens(row: &DatabaseRow<'_>, column: usize) -> Result<Option<u64>, DbError> {
    row.get::<_, Option<i64>>(column)?
        .map(|value| u64::try_from(value).map_err(|_| DbError::integral_value_out_of_range()))
        .transpose()
}

fn add(left: u64, right: u64) -> Result<u64, Error> {
    left.checked_add(right)
        .filter(|n| *n <= i64::MAX as u64)
        .ok_or(Error::Corrupt)
}
fn update_charge(
    tx: &Transaction<'_>,
    tenant: &TenantId,
    job: &JobId,
    day: i64,
    old: u64,
    new: u64,
    now: i64,
) -> Result<(), Error> {
    let (job_charged,day_charged): (u64,u64) = tx.query_row(
        "SELECT j.charged,d.charged FROM llm_jobs j JOIN llm_days d ON d.tenant=j.tenant WHERE j.job_id=?1 AND j.tenant=?2 AND d.day=?3",
        params![job.as_str(),tenant.as_str(),day], |r| Ok((tokens(r,0)?,tokens(r,1)?)))?;
    let job_new = add(job_charged.checked_sub(old).ok_or(Error::Corrupt)?, new)?;
    let day_new = add(day_charged.checked_sub(old).ok_or(Error::Corrupt)?, new)?;
    tx.execute(
        include_str!("../../sql/portable/job_charge.sql"),
        params![to_i64(job_new)?, to_i64(job_new)?, now, job.as_str()],
    )?;
    tx.execute(
        include_str!("../../sql/portable/day_charge.sql"),
        params![
            to_i64(day_new)?,
            to_i64(day_new)?,
            now,
            tenant.as_str(),
            day
        ],
    )?;
    Ok(())
}
fn release(
    tx: &Transaction<'_>,
    call: &CallIdentity,
    row: &CallRow,
    now: i64,
) -> Result<(), Error> {
    update_charge(tx, &call.tenant, &call.job, row.day, row.charged, 0, now)?;
    tx.execute(
        "UPDATE llm_calls SET state='released',charged=0,updated_at=?1 WHERE id=?2",
        params![now, call.id],
    )?;
    super::private_audit::close_unsent(tx, call, now)?;
    audit(tx, &call.tenant, &call.job, "llm_released", None, now)
}

pub(super) fn preview_only(tx: &Transaction<'_>, job: &JobId) -> Result<bool, Error> {
    Ok(tx.query_row("SELECT EXISTS(SELECT 1 FROM llm_jobs WHERE job_id=?1 AND preview_only=1)
        OR EXISTS(SELECT 1 FROM llm_calls c JOIN llm_days d ON d.tenant=c.tenant AND d.day=c.day WHERE c.job_id=?1 AND d.over_budget=1)",
        [job.as_str()], |r| r.get(0))?)
}
pub(super) fn guard_success(
    tx: &Transaction<'_>,
    lease: &Lease,
    artifact: bool,
) -> Result<(), Error> {
    let pending: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM llm_calls WHERE job_id=?1 AND state IN ('reserved','sent'))",
        [lease.id.as_str()],
        |r| r.get(0),
    )?;
    let private = super::private_audit::required(tx, &lease.id, &lease.tenant)?;
    if pending || (private && super::private_audit::pending(tx, &lease.id, &lease.tenant)?) {
        return Err(Error::SuggestionPending);
    }
    if artifact && (preview_only(tx, &lease.id)? || private) {
        return Err(Error::SuggestionBudget);
    }
    Ok(())
}

/// Close calls in the same transaction as cancellation/failure/recovery.
/// Returns whether any network call was ever admitted for this job.
pub(super) fn close_calls(
    tx: &Transaction<'_>,
    tenant: &TenantId,
    job: &JobId,
    now: i64,
) -> Result<bool, Error> {
    let reserved = {
        let mut query = tx.prepare("SELECT id,lease_token,owner,day,reserved FROM llm_calls WHERE job_id=?1 AND tenant=?2 AND state='reserved'")?;
        query
            .query_map(params![job.as_str(), tenant.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    tokens(r, 4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    for (id, token, owner, day, reserved) in reserved {
        let call = CallIdentity {
            audit_required: false,
            id,
            tenant: tenant.clone(),
            job: job.clone(),
            attempt: 0,
            token,
            owner,
        };
        release(
            tx,
            &call,
            &CallRow {
                state: "reserved".into(),
                day,
                reserved,
                charged: reserved,
                usage: None,
            },
            now,
        )?;
    }
    let sent = tx.execute("UPDATE llm_calls SET state='unknown',unknown_reason='interrupted',updated_at=?1 WHERE job_id=?2 AND tenant=?3 AND state='sent'", params![now,job.as_str(),tenant.as_str()])?;
    if sent > 0 {
        audit(tx, tenant, job, "llm_unknown", None, now)?;
    }
    tx.execute(
        include_str!("../../sql/portable/audit_claim_delete_job.sql"),
        params![tenant.as_str(), job.as_str()],
    )?;
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM llm_jobs WHERE job_id=?1 AND tenant=?2 AND network_seen=1)",
        params![job.as_str(), tenant.as_str()],
        |r| r.get(0),
    )?)
}

pub(super) fn cleanup(tx: &Transaction<'_>, now: i64, ttl: i64) -> Result<(), Error> {
    tx.execute(
        include_str!("../../sql/portable/gc_llm_jobs.sql"),
        [now.saturating_sub(ttl)],
    )?;
    tx.execute(
        include_str!("../../sql/portable/gc_llm_days.sql"),
        params![now / DAY_MS, now.saturating_sub(ttl)],
    )?;
    Ok(())
}

pub(super) fn validate(connection: &impl DatabaseSession) -> Result<(), Error> {
    let invalid: bool = connection.query_row("SELECT
        EXISTS(SELECT 1 FROM llm_jobs j WHERE j.charged<>(SELECT coalesce(sum(charged),0) FROM llm_calls c WHERE c.job_id=j.job_id)
          OR j.network_seen<>CASE WHEN EXISTS(SELECT 1 FROM llm_calls c WHERE c.job_id=j.job_id AND c.sent_at IS NOT NULL) THEN 1 ELSE 0 END
          OR (j.charged>j.token_limit AND j.preview_only=0)
          OR (j.preview_only=0 AND EXISTS(SELECT 1 FROM llm_calls c WHERE c.job_id=j.job_id AND c.state='settled' AND c.charged>c.reserved)))
        OR EXISTS(SELECT 1 FROM llm_days d WHERE d.charged<(SELECT coalesce(sum(charged),0) FROM llm_calls c WHERE c.tenant=d.tenant AND c.day=d.day)
          OR (d.charged>d.token_limit AND d.over_budget=0))
        OR EXISTS(SELECT 1 FROM llm_calls c JOIN attempts a ON a.job_id=c.job_id AND a.attempt=c.job_attempt WHERE c.owner<>a.owner OR c.lease_token<>a.token)
        OR EXISTS(SELECT 1 FROM llm_calls c JOIN jobs j ON j.id=c.job_id WHERE c.state IN ('reserved','sent') AND (j.state<>'running' OR j.lease_token IS NULL OR j.lease_token<>c.lease_token OR j.owner IS NULL OR j.owner<>c.owner))", [], |r| r.get(0))?;
    if invalid { Err(Error::Corrupt) } else { Ok(()) }
}
