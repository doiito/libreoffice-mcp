use super::*;
use sha2::Sha256;

/// Trusted local operator view. This is never a public result or MCP resource.
pub struct PrivateSuggestionAudit {
    pub prompt: PrivateAuditPrompt,
    pub receipt: PrivateAuditReceipt,
    pub evaluation: Option<PrivateAuditEvaluation>,
}

pub(in crate::store) struct VerifiedEvaluation {
    pub batch: u32,
    pub prompt_version: String,
    pub evaluation: PrivateAuditEvaluation,
}

struct ReceiptRow {
    id: String,
    raw: Option<Zeroizing<Vec<u8>>>,
    decoded: Option<Zeroizing<Vec<u8>>>,
    source: String,
    state: String,
    missing: Option<String>,
    status: Option<u16>,
    outcome: String,
    created: i64,
    updated: i64,
    checksum: Option<String>,
    batch: u32,
    expires: i64,
    checked_at: Option<i64>,
}
fn bounded_blob(
    row: &DatabaseRow<'_>,
    col: usize,
    limit: usize,
) -> Result<Option<Zeroizing<Vec<u8>>>, DbError> {
    row.get_ref(col)?
        .as_blob_or_null()?
        .map(|value| {
            if value.len() > limit {
                Err(DbError::integral_value_out_of_range())
            } else {
                Ok(Zeroizing::new(value.to_vec()))
            }
        })
        .transpose()
}
fn load(
    tx: &impl DatabaseSession,
    tenant: &TenantId,
    job: &JobId,
    call: &str,
    now: i64,
) -> Result<(PromptRow, ReceiptRow), Error> {
    let prompt = read(tx, tenant, job, call, now)?;
    let row = tx
        .query_row(
            include_str!("../../../sql/portable/audit_receipt.sql"),
            params![call, tenant.as_str(), job.as_str(), now],
            |r| {
                Ok(ReceiptRow {
                    id: r.get(0)?,
                    raw: bounded_blob(r, 1, PRIVATE_RECEIPT_LIMIT)?,
                    decoded: bounded_blob(r, 2, PRIVATE_DECODED_LIMIT)?,
                    source: r.get(3)?,
                    state: r.get(4)?,
                    missing: r.get(5)?,
                    status: r.get(6)?,
                    outcome: r.get(7)?,
                    created: r.get(8)?,
                    updated: r.get(9)?,
                    checksum: r.get(10)?,
                    batch: r.get(11)?,
                    expires: r.get(12)?,
                    checked_at: r.get(13)?,
                })
            },
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    Ok((prompt, row))
}

fn hash(parts: &[Option<&[u8]>]) -> Result<Digest, Error> {
    let mut digest = Sha256::new();
    digest.update(b"lomcp-private-audit-sha256/v1\0");
    for part in parts {
        match part {
            None => digest.update([0]),
            Some(bytes) => {
                digest.update([1]);
                digest.update((bytes.len() as u64).to_be_bytes());
                digest.update(bytes);
            }
        }
    }
    Ok(Digest::parse(format!("{:x}", digest.finalize()))?)
}
fn payload_digest(
    identity: (&TenantId, &JobId, &str),
    row: &ReceiptRow,
    prompt: &PrivateAuditPrompt,
    receipt: &PrivateAuditReceipt,
    updated: i64,
) -> Result<Digest, Error> {
    let (tenant, job, call) = identity;
    let meta = receipt.metadata();
    let status = meta.status.map(u16::to_be_bytes);
    hash(&[
        Some(b"receipt"),
        Some(tenant.as_str().as_bytes()),
        Some(job.as_str().as_bytes()),
        Some(call.as_bytes()),
        Some(row.id.as_bytes()),
        Some(prompt.request_digest().as_str().as_bytes()),
        Some(prompt.bytes_for_audit()),
        Some(meta.source.as_str().as_bytes()),
        Some(meta.body_state.as_str().as_bytes()),
        meta.missing_reason.map(|v| v.as_str().as_bytes()),
        status.as_ref().map(|v| v.as_slice()),
        Some(meta.outcome.as_str().as_bytes()),
        receipt.raw_for_audit(),
        receipt.decoded_for_audit(),
        Some(&row.created.to_be_bytes()),
        Some(&updated.to_be_bytes()),
    ])
}
pub(super) fn evaluation_binding(
    tenant: &TenantId,
    job: &JobId,
    batch: u32,
    payload: &Digest,
) -> Result<Digest, Error> {
    hash(&[
        Some(b"evaluation"),
        Some(tenant.as_str().as_bytes()),
        Some(job.as_str().as_bytes()),
        Some(&batch.to_be_bytes()),
        Some(payload.as_str().as_bytes()),
    ])
}

pub(super) fn cached(
    tx: &impl DatabaseSession,
    tenant: &TenantId,
    cache_digest: &Digest,
    request_digest: &Digest,
    now: i64,
) -> Result<Option<PrivateSuggestionCacheHit>, Error> {
    let Some((blob_id, created_at, expires_at)) = tx
        .query_row(
            include_str!("../../../sql/portable/audit_cache_index.sql"),
            params![tenant.as_str(), cache_digest.as_str(), now],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let (origin, call): (String, String) = tx
        .query_row(
            include_str!("../../../sql/portable/audit_cache_origin.sql"),
            params![blob_id, tenant.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Error::Corrupt)?;
    let origin = JobId::parse(origin).map_err(|_| Error::Corrupt)?;
    let (prompt, mut row) = load(tx, tenant, &origin, &call, now)?;
    if row.id != blob_id
        || prompt.state != "recorded"
        || prompt.reserved != 0
        || prompt.prompt.request_digest() != request_digest
        || expires_at != row.expires
        || created_at != row.updated
        || created_at >= expires_at
    {
        return Err(Error::Corrupt);
    }
    let (receipt, payload_digest) =
        checked_receipt((tenant, &origin, &call), &mut row, &prompt.prompt)?;
    if receipt.metadata().outcome != AuditOutcome::Success {
        return Err(Error::Corrupt);
    }
    let decoded = receipt.decoded_for_audit().ok_or(Error::Corrupt)?;
    let decoded = String::from_utf8(decoded.to_vec()).map_err(|_| Error::Corrupt)?;
    Ok(Some(PrivateSuggestionCacheHit {
        cache_digest: cache_digest.clone(),
        blob_id,
        payload_digest,
        request_digest: request_digest.clone(),
        decoded: Zeroizing::new(decoded),
        expires_at,
    }))
}

fn claim_matches(call: &CallIdentity, claim: &PrivateSuggestionCacheClaim) -> bool {
    claim.tenant == call.tenant
        && claim.job == call.job
        && claim.attempt == call.attempt
        && claim.token == call.token
        && claim.owner == call.owner
}
fn checked_receipt(
    identity: (&TenantId, &JobId, &str),
    row: &mut ReceiptRow,
    prompt: &PrivateAuditPrompt,
) -> Result<(PrivateAuditReceipt, Digest), Error> {
    let meta = PrivateReceiptMetadata {
        source: AuditReceiptSource::parse(&row.source)?,
        body_state: AuditBodyState::parse(&row.state)?,
        missing_reason: row
            .missing
            .as_deref()
            .map(AuditMissingReason::parse)
            .transpose()?,
        status: row.status,
        outcome: AuditOutcome::parse(&row.outcome)?,
    };
    let receipt = PrivateAuditReceipt::from_owned(
        prompt.request_digest().clone(),
        meta,
        row.raw.take(),
        row.decoded.take(),
    )
    .map_err(|_| Error::Corrupt)?;
    let expected = payload_digest(identity, row, prompt, &receipt, row.updated)?;
    if row.checksum.as_deref() != Some(expected.as_str()) || row.checked_at != Some(row.updated) {
        return Err(Error::Corrupt);
    }
    Ok((receipt, expected))
}
fn evaluation(
    tx: &impl DatabaseSession,
    identity: (&TenantId, &JobId),
    row: &ReceiptRow,
    prompt: &PrivateAuditPrompt,
    receipt: &PrivateAuditReceipt,
    payload: &Digest,
    now: i64,
) -> Result<Option<PrivateAuditEvaluation>, Error> {
    let (tenant, job) = identity;
    let input = tx
        .query_row(
            include_str!("../../../sql/portable/audit_evaluation.sql"),
            params![job.as_str(), tenant.as_str(), row.batch, now],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    bounded_blob(r, 4, PRIVATE_EVALUATION_LIMIT)?,
                    tokens(r, 5)?,
                    tokens(r, 6)?,
                ))
            },
        )
        .optional()?;
    let Some((blob, request, source, state, body, stored, reserved)) = input else {
        return if receipt.metadata().outcome == AuditOutcome::Success {
            Err(Error::Corrupt)
        } else {
            Ok(None)
        };
    };
    if receipt.metadata().outcome != AuditOutcome::Success {
        return if blob == row.id {
            Err(Error::Corrupt)
        } else {
            Ok(None)
        };
    }
    if blob != row.id
        || request != prompt.request_digest().as_str()
        || source != "network"
        || state != "complete"
        || reserved != 0
    {
        return Err(Error::Corrupt);
    }
    let body = body.ok_or(Error::Corrupt)?;
    if stored != BLOB_METADATA + body.len() as u64 {
        return Err(Error::Corrupt);
    }
    Ok(Some(
        PrivateAuditEvaluation::from_encoded(
            body,
            &evaluation_binding(tenant, job, row.batch, payload)?,
        )
        .map_err(|_| Error::Corrupt)?,
    ))
}

/// Reconstruct every current evaluation from the immutable Prompt/receipt
/// graph. This is the only input accepted by final fill authorization.
pub(in crate::store) fn verified_evaluations(
    tx: &impl DatabaseSession,
    tenant: &TenantId,
    preview_job: &JobId,
    now: i64,
) -> Result<Vec<VerifiedEvaluation>, Error> {
    let rows = {
        let mut statement =
            tx.prepare(include_str!("../../../sql/portable/audit_fill_refs.sql"))?;
        statement
            .query_map(params![preview_job.as_str(), tenant.as_str(), now], |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    bounded_blob(row, 5, PRIVATE_EVALUATION_LIMIT)?,
                    tokens(row, 6)?,
                    tokens(row, 7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    if rows.is_empty() {
        return Err(Error::SuggestionConflict);
    }
    let mut result = Vec::with_capacity(rows.len());
    for (batch, blob, request, source, state, encoded, stored, reserved, expires, origin, call) in
        rows
    {
        if !matches!(source.as_str(), "network" | "cache")
            || state != "complete"
            || reserved != 0
            || expires <= now
        {
            return Err(Error::Corrupt);
        }
        let encoded = encoded.ok_or(Error::Corrupt)?;
        if stored != BLOB_METADATA + encoded.len() as u64 {
            return Err(Error::Corrupt);
        }
        let origin = JobId::parse(origin).map_err(|_| Error::Corrupt)?;
        let (prompt, mut receipt_row) = load(tx, tenant, &origin, &call, now)?;
        if prompt.state != "recorded"
            || prompt.reserved != 0
            || receipt_row.id != blob
            || prompt.prompt.request_digest().as_str() != request
            || expires > receipt_row.expires
            || (source == "network" && (origin != *preview_job || receipt_row.batch != batch))
        {
            return Err(Error::Corrupt);
        }
        let (receipt, payload) = checked_receipt(
            (tenant, &origin, call.as_str()),
            &mut receipt_row,
            &prompt.prompt,
        )?;
        if receipt.metadata().outcome != AuditOutcome::Success {
            return Err(Error::Corrupt);
        }
        let evaluation = PrivateAuditEvaluation::from_encoded(
            encoded,
            &evaluation_binding(tenant, preview_job, batch, &payload)?,
        )
        .map_err(|_| Error::Corrupt)?;
        result.push(VerifiedEvaluation {
            batch,
            prompt_version: prompt.prompt.prompt_version().to_owned(),
            evaluation,
        });
    }
    Ok(result)
}

impl JobStore {
    /// Call settle_suggestion_call or mark_suggestion_unknown FIRST. This
    /// transaction never changes fees, sends HTTP, or revives a cancelled job.
    pub fn persist_private_suggestion_receipt(
        &self,
        sent: &SentSuggestionCall,
        receipt: &PrivateAuditReceipt,
        evaluated: Option<&PrivateAuditEvaluation>,
    ) -> Result<(), Error> {
        self.persist_private_suggestion_receipt_inner(sent, receipt, evaluated, None)
    }

    /// Publish a successful response and its exclusive cache claim in the same
    /// transaction as the immutable private receipt.
    pub fn persist_private_suggestion_receipt_cached(
        &self,
        sent: &SentSuggestionCall,
        receipt: &PrivateAuditReceipt,
        evaluated: &PrivateAuditEvaluation,
        claim: &PrivateSuggestionCacheClaim,
    ) -> Result<(), Error> {
        self.persist_private_suggestion_receipt_inner(sent, receipt, Some(evaluated), Some(claim))
    }

    fn persist_private_suggestion_receipt_inner(
        &self,
        sent: &SentSuggestionCall,
        receipt: &PrivateAuditReceipt,
        evaluated: Option<&PrivateAuditEvaluation>,
        claim: Option<&PrivateSuggestionCacheClaim>,
    ) -> Result<(), Error> {
        let call = &sent.0;
        if !call.audit_required {
            return Err(Error::SuggestionConflict);
        }
        if claim.is_some_and(|value| !claim_matches(call, value)) {
            return Err(Error::SuggestionConflict);
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settled = self.audit_settlement(&tx, call)?;
        let success = receipt.metadata().outcome == AuditOutcome::Success;
        if success != evaluated.is_some() || success && !settled {
            return Err(Error::SuggestionConflict);
        }
        let now = self.now()?;
        let (prompt, mut row) = load(&tx, &call.tenant, &call.job, &call.id, now)?;
        if receipt.request_digest() != prompt.prompt.request_digest() {
            return Err(Error::SuggestionConflict);
        }
        let identity = (&call.tenant, &call.job, call.id.as_str());
        if prompt.state == "recorded" {
            let (existing, checksum) = checked_receipt(identity, &mut row, &prompt.prompt)?;
            let existing_eval = evaluation(
                &tx,
                (&call.tenant, &call.job),
                &row,
                &prompt.prompt,
                &existing,
                &checksum,
                now,
            )?;
            if payload_digest(identity, &row, &prompt.prompt, receipt, row.updated)? != checksum
                || existing_eval.as_ref().map(|v| v.json_for_audit())
                    != evaluated.map(|v| v.json_for_audit())
            {
                return Err(Error::SuggestionConflict);
            }
            if let Some(claim) = claim {
                let published: u32 = tx.query_row(
                    include_str!("../../../sql/portable/audit_cache_published.sql"),
                    params![
                        call.tenant.as_str(),
                        claim.cache_digest.as_str(),
                        row.id,
                        now
                    ],
                    |r| r.get(0),
                )?;
                if published != 1 {
                    return Err(Error::SuggestionConflict);
                }
            }
            return Ok(());
        }
        if prompt.state != "reserved"
            || prompt.reserved != PRIVATE_OUTPUT_RESERVATION
            || row.checksum.is_some()
            || row.checked_at.is_some()
            || now < row.created
        {
            return Err(Error::SuggestionConflict);
        }
        let checksum = payload_digest(identity, &row, &prompt.prompt, receipt, now)?;
        let encoded = evaluated
            .map(|v| {
                v.encoded_for(&evaluation_binding(
                    &call.tenant,
                    &call.job,
                    row.batch,
                    &checksum,
                )?)
            })
            .transpose()?;
        let stored = BLOB_METADATA
            + prompt.prompt.bytes_for_audit().len() as u64
            + receipt.stored_payload_bytes();
        let ref_stored = encoded
            .as_ref()
            .map_or(0, |v| BLOB_METADATA + v.len() as u64);
        if receipt.stored_payload_bytes() + ref_stored > prompt.reserved {
            return Err(Error::Capacity);
        }
        let meta = receipt.metadata();
        if tx.execute(
            include_str!("../../../sql/portable/audit_record.sql"),
            params![
                receipt.raw_for_audit(),
                receipt.decoded_for_audit(),
                meta.source.as_str(),
                meta.body_state.as_str(),
                meta.missing_reason.map(|v| v.as_str()),
                meta.status,
                meta.outcome.as_str(),
                to_i64(stored)?,
                now,
                row.id,
                call.tenant.as_str(),
                to_i64(prompt.reserved)?,
            ],
        )? != 1
        {
            return Err(Error::SuggestionConflict);
        }
        tx.execute(
            include_str!("../../../sql/portable/audit_check_insert.sql"),
            params![row.id, call.tenant.as_str(), checksum.as_str(), now],
        )?;
        if let Some(encoded) = encoded {
            tx.execute(
                include_str!("../../../sql/portable/audit_evaluation_insert.sql"),
                params![
                    call.job.as_str(),
                    call.tenant.as_str(),
                    row.batch,
                    row.id,
                    receipt.request_digest().as_str(),
                    encoded.as_slice(),
                    to_i64(ref_stored)?,
                    now,
                    row.expires,
                ],
            )?;
        }
        if let Some(claim) = claim {
            let cache_rows = tx.execute(
                include_str!("../../../sql/portable/audit_cache_insert.sql"),
                params![
                    call.tenant.as_str(),
                    claim.cache_digest.as_str(),
                    row.id,
                    now,
                    row.expires
                ],
            )?;
            let claim_rows = tx.execute(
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
            if cache_rows != 1 || claim_rows != 1 {
                return Err(Error::SuggestionConflict);
            }
        }
        commit_transaction(tx)?;
        Ok(())
    }

    /// Tenant authorization belongs to the trusted caller. No MCP exposes this.
    pub fn private_suggestion_audit(
        &self,
        tenant: &TenantId,
        job: &JobId,
        call: &str,
    ) -> Result<PrivateSuggestionAudit, Error> {
        let suffix = call
            .strip_prefix("llm_")
            .ok_or(Error::Invalid("suggestion call ID"))?;
        JobId::parse(format!("job_{suffix}"))?;
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        let now = self.now()?;
        let (prompt, mut row) = load(&tx, tenant, job, call, now)?;
        if prompt.state != "recorded" || prompt.reserved != 0 {
            return Err(Error::SuggestionPending);
        }
        let (receipt, checksum) = checked_receipt((tenant, job, call), &mut row, &prompt.prompt)?;
        let evaluation = evaluation(
            &tx,
            (tenant, job),
            &row,
            &prompt.prompt,
            &receipt,
            &checksum,
            now,
        )?;
        Ok(PrivateSuggestionAudit {
            prompt: prompt.prompt,
            receipt,
            evaluation,
        })
    }
}
