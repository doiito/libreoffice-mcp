//! Durable private admission for suggestion preview jobs.
use super::suggestions::tokens;
use super::*;
use crate::private_preview::{
    PRIVATE_PREVIEW_BODY_LIMIT, PRIVATE_PREVIEW_METADATA, PrivateSuggestionInput,
    PrivateSuggestionRequest,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvelopeData {
    input_digest: String,
    request_digest: String,
    semantic_json: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema: String,
    sha256: String,
    binding: String,
    data: EnvelopeData,
}

fn binding(
    tenant: &TenantId,
    job: &JobId,
    input: &Digest,
    request: &Digest,
) -> Result<Digest, Error> {
    let mut hash = Sha256::new();
    for field in [
        b"private-preview-envelope/v1".as_slice(),
        tenant.as_str().as_bytes(),
        job.as_str().as_bytes(),
        input.as_str().as_bytes(),
        request.as_str().as_bytes(),
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    Digest::parse(format!("{:x}", hash.finalize())).map_err(Error::from)
}

fn encode(
    tenant: &TenantId,
    job: &JobId,
    input: &Digest,
    request: &PrivateSuggestionRequest,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let data = EnvelopeData {
        input_digest: input.as_str().into(),
        request_digest: request.request_digest().as_str().into(),
        semantic_json: std::str::from_utf8(request.bytes())
            .map_err(|_| Error::Corrupt)?
            .into(),
    };
    let data_json = Zeroizing::new(serde_json::to_string(&data).map_err(|_| Error::Corrupt)?);
    let data_json = CanonicalJson::parse(&data_json)?;
    let envelope = Envelope {
        schema: "private-suggestion-preview/v1".into(),
        sha256: Digest::of(data_json.as_str().as_bytes()).as_str().into(),
        binding: binding(tenant, job, input, request.request_digest())?
            .as_str()
            .into(),
        data,
    };
    let body = Zeroizing::new(serde_json::to_vec(&envelope).map_err(|_| Error::Corrupt)?);
    if body.len() > PRIVATE_PREVIEW_BODY_LIMIT {
        return Err(Error::Capacity);
    }
    Ok(body)
}

fn decode(
    tenant: &TenantId,
    job: &JobId,
    body: Zeroizing<Vec<u8>>,
) -> Result<(Digest, PrivateSuggestionInput), Error> {
    let envelope: Envelope = serde_json::from_slice(&body).map_err(|_| Error::Corrupt)?;
    let input = Digest::parse(envelope.data.input_digest.clone()).map_err(|_| Error::Corrupt)?;
    let request =
        Digest::parse(envelope.data.request_digest.clone()).map_err(|_| Error::Corrupt)?;
    let data_json =
        Zeroizing::new(serde_json::to_string(&envelope.data).map_err(|_| Error::Corrupt)?);
    let data_json = CanonicalJson::parse(&data_json).map_err(|_| Error::Corrupt)?;
    if envelope.schema != "private-suggestion-preview/v1"
        || envelope.sha256 != Digest::of(data_json.as_str().as_bytes()).as_str()
        || envelope.binding != binding(tenant, job, &input, &request)?.as_str()
    {
        return Err(Error::Corrupt);
    }
    let semantic = Zeroizing::new(envelope.data.semantic_json.into_bytes());
    Ok((
        input,
        PrivateSuggestionInput::from_stored(semantic, request)?,
    ))
}

fn capacity(
    store: &JobStore,
    tx: &Transaction<'_>,
    tenant: &TenantId,
    job: &JobId,
    policy: PrivateAuditPolicy,
    delta: u64,
) -> Result<(), Error> {
    policy.validate()?;
    let (global, local, job_bytes, global_rows, local_rows): (u64, u64, u64, u32, u32) = tx
        .query_row(
            include_str!("../../sql/portable/audit_usage.sql"),
            params![
                tenant.as_str(),
                tenant.as_str(),
                job.as_str(),
                tenant.as_str()
            ],
            |row| {
                Ok((
                    tokens(row, 0)?,
                    tokens(row, 1)?,
                    tokens(row, 2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
    if global
        .checked_add(delta)
        .is_none_or(|n| n > policy.global_bytes)
        || local
            .checked_add(delta)
            .is_none_or(|n| n > policy.tenant_bytes)
        || job_bytes
            .checked_add(delta)
            .is_none_or(|n| n > policy.job_bytes)
        || global_rows
            .checked_add(1)
            .is_none_or(|n| n > policy.global_rows)
        || local_rows
            .checked_add(1)
            .is_none_or(|n| n > policy.tenant_rows)
    {
        return Err(Error::Capacity);
    }
    storage_capacity(tx, &store.policy, tenant, delta)
}

pub(super) struct RecordContext<'a> {
    pub tenant: &'a TenantId,
    pub job: &'a JobId,
    pub input: &'a Digest,
    pub policy: PrivateAuditPolicy,
    pub now: i64,
}

pub(super) fn record(
    store: &JobStore,
    tx: &Transaction<'_>,
    context: RecordContext<'_>,
    request: &PrivateSuggestionRequest,
) -> Result<(), Error> {
    let body = encode(context.tenant, context.job, context.input, request)?;
    let stored = PRIVATE_PREVIEW_METADATA
        .checked_add(body.len() as u64)
        .ok_or(Error::Capacity)?;
    capacity(
        store,
        tx,
        context.tenant,
        context.job,
        context.policy,
        stored,
    )?;
    let expires = time_after(
        context.now,
        i64::from(context.policy.retention_days) * 86_400_000,
    )?;
    if tx.execute(
        include_str!("../../sql/portable/private_preview_insert.sql"),
        params![
            context.job.as_str(),
            context.tenant.as_str(),
            context.input.as_str(),
            request.request_digest().as_str(),
            body.as_slice(),
            to_i64(stored)?,
            context.now,
            expires,
        ],
    )? != 1
    {
        return Err(Error::SuggestionConflict);
    }
    Ok(())
}

pub(super) fn check_existing(
    tx: &impl DatabaseSession,
    tenant: &TenantId,
    job: &str,
    request: &PrivateSuggestionRequest,
    now: i64,
) -> Result<(), Error> {
    let row: Option<(String, String, i64)> = tx
        .query_row(
            include_str!("../../sql/portable/private_preview_existing.sql"),
            params![job, tenant.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if !row.is_some_and(|(_stored_input, digest, expires)| {
        digest == request.request_digest().as_str() && expires > now
    }) {
        return Err(Error::IdempotencyConflict);
    }
    Ok(())
}

pub(super) fn load(
    tx: &impl DatabaseSession,
    lease: &Lease,
    now: i64,
) -> Result<Option<PrivateSuggestionInput>, Error> {
    let row: Option<(String, String, Zeroizing<Vec<u8>>, i64)> = tx
        .query_row(
            include_str!("../../sql/portable/private_preview_load.sql"),
            params![lease.id.as_str(), lease.tenant.as_str()],
            |row| {
                let reference = row.get_ref(2)?;
                let body = reference.as_blob()?;
                if body.len() > PRIVATE_PREVIEW_BODY_LIMIT {
                    return Err(DbError::integral_value_out_of_range());
                }
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    Zeroizing::new(body.to_vec()),
                    row.get(3)?,
                ))
            },
        )
        .optional()?;
    let Some((stored_input, stored_request, body, expires)) = row else {
        return Ok(None);
    };
    if lease.operation != Operation::Fill
        || stored_input != lease.input_digest.as_str()
        || expires <= now
    {
        return Err(Error::SuggestionConflict);
    }
    let (input, request) = decode(&lease.tenant, &lease.id, body)?;
    if input != lease.input_digest || stored_request != request.request_digest().as_str() {
        return Err(Error::Corrupt);
    }
    Ok(Some(request))
}

pub(super) fn cleanup(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    tx.execute(
        include_str!("../../sql/portable/private_preview_gc.sql"),
        [now],
    )?;
    Ok(())
}
