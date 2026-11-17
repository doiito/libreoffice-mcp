use super::suggestions::tokens;
use super::*;
use crate::private_audit::{BLOB_METADATA, SESSION_METADATA};
use crate::suggestions::CallIdentity;
use zeroize::Zeroizing;
mod cache;
pub(super) mod receipt;
pub use receipt::PrivateSuggestionAudit;

pub(super) fn required(
    tx: &impl DatabaseSession,
    job: &JobId,
    tenant: &TenantId,
) -> Result<bool, Error> {
    Ok(tx.query_row(
        include_str!("../../sql/portable/audit_required.sql"),
        params![job.as_str(), tenant.as_str()],
        |r| r.get::<_, u32>(0),
    )? > 0)
}

pub(super) fn reserve(
    store: &JobStore,
    tx: &Transaction<'_>,
    lease: &Lease,
    request: &SuggestionCallRequest,
    input: (PrivateAuditPolicy, &PrivateAuditPrompt),
    call: &str,
    now: i64,
) -> Result<(), Error> {
    let (policy, prompt) = input;
    let stored = BLOB_METADATA + prompt.bytes_for_audit().len() as u64;
    ensure_session(
        store,
        tx,
        lease,
        &request.execution_digest,
        policy,
        (stored + PRIVATE_OUTPUT_RESERVATION, 3),
        now,
    )?;
    let blob = store.next_id()?.as_str().replacen("job_", "rcp_", 1);
    let n = tx.execute(
        include_str!("../../sql/portable/audit_blob_insert.sql"),
        params![
            blob,
            call,
            request.request_digest.as_str(),
            prompt.sha256().as_str(),
            prompt.bytes_for_audit(),
            to_i64(PRIVATE_OUTPUT_RESERVATION)?,
            to_i64(stored)?,
            now,
            now,
            lease.id.as_str(),
            lease.tenant.as_str()
        ],
    )?;
    if n != 1 {
        return Err(Error::Corrupt);
    }
    Ok(())
}

fn session(tx: &impl DatabaseSession, lease: &Lease) -> Result<Option<(String, i64)>, Error> {
    Ok(tx
        .query_row(
            include_str!("../../sql/portable/audit_session.sql"),
            params![lease.id.as_str(), lease.tenant.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub(super) fn capacity(
    store: &JobStore,
    tx: &Transaction<'_>,
    lease: &Lease,
    policy: PrivateAuditPolicy,
    delta: u64,
    rows: u32,
) -> Result<(), Error> {
    let (global, tenant, job, global_rows, tenant_rows): (u64, u64, u64, u32, u32) = tx.query_row(
        include_str!("../../sql/portable/audit_usage.sql"),
        params![
            lease.tenant.as_str(),
            lease.tenant.as_str(),
            lease.id.as_str(),
            lease.tenant.as_str()
        ],
        |r| {
            Ok((
                tokens(r, 0)?,
                tokens(r, 1)?,
                tokens(r, 2)?,
                r.get(3)?,
                r.get(4)?,
            ))
        },
    )?;
    if global
        .checked_add(delta)
        .is_none_or(|n| n > policy.global_bytes)
        || tenant
            .checked_add(delta)
            .is_none_or(|n| n > policy.tenant_bytes)
        || job.checked_add(delta).is_none_or(|n| n > policy.job_bytes)
        || global_rows
            .checked_add(rows)
            .is_none_or(|n| n > policy.global_rows)
        || tenant_rows
            .checked_add(rows)
            .is_none_or(|n| n > policy.tenant_rows)
    {
        return Err(Error::Capacity);
    }
    storage_capacity(tx, &store.policy, &lease.tenant, delta)?;
    Ok(())
}

pub(super) fn ensure_session(
    store: &JobStore,
    tx: &Transaction<'_>,
    lease: &Lease,
    execution: &Digest,
    policy: PrivateAuditPolicy,
    extra: (u64, u32),
    now: i64,
) -> Result<i64, Error> {
    let (extra_bytes, extra_rows) = extra;
    if let Some((digest, expiry)) = session(tx, lease)? {
        if digest != execution.as_str() {
            return Err(Error::SuggestionConflict);
        }
        if expiry <= now {
            return Err(Error::Expired);
        }
        capacity(store, tx, lease, policy, extra_bytes, extra_rows)?;
        return Ok(expiry);
    }
    let expiry = time_after(now, i64::from(policy.retention_days) * 86_400_000)?;
    capacity(
        store,
        tx,
        lease,
        policy,
        extra_bytes
            .checked_add(SESSION_METADATA)
            .ok_or(Error::Capacity)?,
        extra_rows.checked_add(1).ok_or(Error::Capacity)?,
    )?;
    {
        let n = tx.execute(
            include_str!("../../sql/portable/audit_session_insert.sql"),
            params![
                execution.as_str(),
                now,
                expiry,
                lease.id.as_str(),
                lease.tenant.as_str()
            ],
        )?;
        if n != 1 {
            return Err(Error::Corrupt);
        }
    }
    Ok(expiry)
}

struct PromptRow {
    prompt: PrivateAuditPrompt,
    state: String,
    reserved: u64,
}
fn read(
    connection: &impl DatabaseSession,
    tenant: &TenantId,
    job: &JobId,
    call: &str,
    now: i64,
) -> Result<PromptRow, Error> {
    let row = connection
        .query_row(
            include_str!("../../sql/portable/audit_prompt.sql"),
            params![call, tenant.as_str(), job.as_str(), now],
            |r| {
                let reference = r.get_ref(0)?;
                let value = reference.as_blob()?;
                if value.len() > PRIVATE_PROMPT_LIMIT {
                    return Err(DbError::integral_value_out_of_range());
                }
                Ok((
                    Zeroizing::new(value.to_vec()),
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    tokens(r, 4)?,
                    tokens(r, 5)?,
                    r.get_ref(6)?.as_blob_or_null()?.map_or(0, |v| v.len()),
                    r.get_ref(7)?.as_blob_or_null()?.map_or(0, |v| v.len()),
                ))
            },
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    let prompt = PrivateAuditPrompt::from_owned(row.0).map_err(|_| Error::Corrupt)?;
    if prompt.request_digest().as_str() != row.1
        || prompt.sha256().as_str() != row.2
        || row.6 > PRIVATE_RECEIPT_LIMIT
        || row.7 > PRIVATE_DECODED_LIMIT
        || row.5
            != BLOB_METADATA + prompt.bytes_for_audit().len() as u64 + row.6 as u64 + row.7 as u64
    {
        return Err(Error::Corrupt);
    }
    Ok(PromptRow {
        prompt,
        state: row.3,
        reserved: row.4,
    })
}

pub(super) fn authorize_send(
    tx: &impl DatabaseSession,
    call: &CallIdentity,
    now: i64,
) -> Result<(), Error> {
    let present = required(tx, &call.job, &call.tenant)?;
    if !call.audit_required {
        return if present {
            Err(Error::SuggestionConflict)
        } else {
            Ok(())
        };
    }
    if !present {
        return Err(Error::SuggestionConflict);
    }
    let row = read(tx, &call.tenant, &call.job, &call.id, now)?;
    if row.state != "reserved" || row.reserved < PRIVATE_OUTPUT_RESERVATION {
        return Err(Error::SuggestionConflict);
    }
    Ok(())
}

pub(super) fn close_unsent(
    tx: &Transaction<'_>,
    call: &CallIdentity,
    now: i64,
) -> Result<(), Error> {
    tx.execute(
        include_str!("../../sql/portable/audit_close_call.sql"),
        params![now, call.id, call.tenant.as_str()],
    )?;
    Ok(())
}

pub(super) fn pending(
    tx: &impl DatabaseSession,
    job: &JobId,
    tenant: &TenantId,
) -> Result<bool, Error> {
    Ok(tx.query_row(
        include_str!("../../sql/portable/audit_pending.sql"),
        params![job.as_str(), tenant.as_str(), job.as_str(), tenant.as_str()],
        |r| r.get::<_, u32>(0),
    )? > 0)
}

pub(super) fn cleanup(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    for sql in [
        include_str!("../../sql/portable/audit_gc_cache.sql"),
        include_str!("../../sql/portable/audit_gc_claims.sql"),
        include_str!("../../sql/portable/audit_gc_refs.sql"),
        include_str!("../../sql/portable/audit_gc_job_days.sql"),
        include_str!("../../sql/portable/audit_gc_sessions.sql"),
    ] {
        tx.execute(sql, [now])?;
    }
    tx.execute(include_str!("../../sql/portable/audit_gc_checks.sql"), [])?;
    tx.execute(include_str!("../../sql/portable/audit_gc_blobs.sql"), [])?;
    Ok(())
}

impl JobStore {
    /// Trusted operator audit access, separate from job-result/artifact TTL.
    /// Tenant authorization is the caller's responsibility; no MCP uses it.
    pub fn private_suggestion_prompt(
        &self,
        tenant: &TenantId,
        job: &JobId,
        call: &str,
    ) -> Result<PrivateAuditPrompt, Error> {
        let suffix = call
            .strip_prefix("llm_")
            .ok_or(Error::Invalid("suggestion call ID"))?;
        JobId::parse(format!("job_{suffix}"))?;
        let connection = self.connection()?;
        Ok(read(&connection, tenant, job, call, self.now()?)?.prompt)
    }
}
