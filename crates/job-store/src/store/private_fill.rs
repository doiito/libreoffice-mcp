//! Durable final adoption of privately audited suggestion candidates.
use super::private_audit::receipt::{VerifiedEvaluation, verified_evaluations};
use super::suggestions::tokens;
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::{Zeroize, Zeroizing};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyEvaluation {
    schema: String,
    policy_revision: String,
    policy_sha256: String,
    component_sha256: String,
    suggestions: Vec<EvaluatedSuggestion>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvaluatedSuggestion {
    tag: String,
    value: Option<String>,
    evidence: Option<String>,
    grade: String,
    high_risk: bool,
    confirmation_required: bool,
    automatic_eligible: bool,
    reason: String,
}

impl Drop for EvaluatedSuggestion {
    fn drop(&mut self) {
        if let Some(value) = &mut self.value {
            value.zeroize();
        }
        if let Some(value) = &mut self.evidence {
            value.zeroize();
        }
        self.reason.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredDecision {
    tag: String,
    final_value: String,
    final_digest: String,
    suggestion_digest: String,
    source: String,
}

impl Drop for StoredDecision {
    fn drop(&mut self) {
        self.final_value.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FillData {
    preview_job_id: String,
    execution_digest: String,
    input_digest: String,
    request_digest: String,
    suggestion_digest: String,
    values_digest: String,
    policy_revision: String,
    policy_digest: String,
    component_digest: String,
    prompt_version: String,
    mode: String,
    decisions: Vec<StoredDecision>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FillEnvelope {
    schema: String,
    sha256: String,
    binding: String,
    data: FillData,
}

struct FillRow {
    preview_job: String,
    execution: String,
    input: String,
    request: String,
    suggestions: String,
    values: String,
    policy_revision: String,
    policy: String,
    component: String,
    prompt_version: String,
    mode: String,
    body: Zeroizing<Vec<u8>>,
    stored: u64,
    state: String,
    expires: i64,
}

pub(super) struct RecordContext<'a> {
    tenant: &'a TenantId,
    job: &'a JobId,
    input: &'a Digest,
    audit_policy: PrivateAuditPolicy,
    now: i64,
}

impl<'a> RecordContext<'a> {
    pub(super) fn new(
        tenant: &'a TenantId,
        job: &'a JobId,
        input: &'a Digest,
        audit_policy: PrivateAuditPolicy,
        now: i64,
    ) -> Self {
        Self {
            tenant,
            job,
            input,
            audit_policy,
            now,
        }
    }
}

fn framed_digest(domain: &[u8], fields: &[&[u8]]) -> Result<Digest, Error> {
    let mut hash = Sha256::new();
    hash.update((domain.len() as u64).to_be_bytes());
    hash.update(domain);
    for field in fields {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    Digest::parse(format!("{:x}", hash.finalize())).map_err(Error::from)
}

fn fill_binding(tenant: &TenantId, job: &JobId, request: &Digest) -> Result<Digest, Error> {
    framed_digest(
        b"private-fill-envelope/v1",
        &[
            tenant.as_str().as_bytes(),
            job.as_str().as_bytes(),
            request.as_str().as_bytes(),
        ],
    )
}

fn evaluation_candidates(
    verified: Vec<VerifiedEvaluation>,
    policy: &SuggestionPolicyIdentity,
) -> Result<(BTreeMap<String, EvaluatedSuggestion>, String, Digest), Error> {
    let mut candidates = BTreeMap::new();
    let mut prompt_version = None;
    let mut hash = Sha256::new();
    hash.update(b"private-fill-suggestions/v1");
    for item in verified {
        if prompt_version
            .as_deref()
            .is_some_and(|value| value != item.prompt_version)
        {
            return Err(Error::Corrupt);
        }
        prompt_version.get_or_insert(item.prompt_version);
        let bytes = item.evaluation.json_for_audit();
        hash.update(item.batch.to_be_bytes());
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
        let evaluation: PolicyEvaluation =
            serde_json::from_slice(bytes).map_err(|_| Error::Corrupt)?;
        if evaluation.schema != "suggestion-policy-evaluation/v1"
            || evaluation.policy_revision != policy.revision
            || evaluation.policy_sha256 != policy.policy_digest.as_str()
            || evaluation.component_sha256 != policy.component_digest.as_str()
            || evaluation.suggestions.len() > 500
        {
            return Err(Error::SuggestionConflict);
        }
        for mut suggestion in evaluation.suggestions {
            let valid_value = suggestion.value.as_deref().is_none_or(|value| {
                !value.is_empty() && value.len() <= 32 * 1024 && valid_text(value)
            });
            if suggestion.tag.is_empty()
                || suggestion.tag.len() > 256
                || !valid_text(&suggestion.tag)
                || !valid_value
                || suggestion
                    .evidence
                    .as_deref()
                    .is_some_and(|value| value.len() > 16 * 1024 || !valid_text(value))
                || suggestion.reason.len() > 4096
                || !valid_text(&suggestion.reason)
                || !matches!(
                    suggestion.grade.as_str(),
                    "explicit" | "context_hit" | "assumed" | "uncertain"
                )
                || suggestion.automatic_eligible
                    && (suggestion.value.is_none()
                        || suggestion.high_risk
                        || suggestion.confirmation_required)
                || candidates.contains_key(&suggestion.tag)
            {
                return Err(Error::Corrupt);
            }
            let tag = suggestion.tag.clone();
            candidates.insert(
                tag,
                EvaluatedSuggestion {
                    tag: std::mem::take(&mut suggestion.tag),
                    value: std::mem::take(&mut suggestion.value),
                    evidence: std::mem::take(&mut suggestion.evidence),
                    grade: std::mem::take(&mut suggestion.grade),
                    high_risk: suggestion.high_risk,
                    confirmation_required: suggestion.confirmation_required,
                    automatic_eligible: suggestion.automatic_eligible,
                    reason: std::mem::take(&mut suggestion.reason),
                },
            );
        }
    }
    let prompt_version = prompt_version.ok_or(Error::SuggestionConflict)?;
    Ok((
        candidates,
        prompt_version,
        Digest::parse(format!("{:x}", hash.finalize()))?,
    ))
}

fn encode(tenant: &TenantId, job: &JobId, data: FillData) -> Result<Zeroizing<Vec<u8>>, Error> {
    let serialized = Zeroizing::new(serde_json::to_string(&data).map_err(|_| Error::Corrupt)?);
    let canonical = CanonicalJson::parse(&serialized)?;
    let request = Digest::parse(data.request_digest.clone()).map_err(|_| Error::Corrupt)?;
    let envelope = FillEnvelope {
        schema: "private-fill-authorization/v1".into(),
        sha256: Digest::of(canonical.as_str().as_bytes()).as_str().into(),
        binding: fill_binding(tenant, job, &request)?.as_str().into(),
        data,
    };
    let encoded = Zeroizing::new(serde_json::to_vec(&envelope).map_err(|_| Error::Corrupt)?);
    if encoded.len() > PRIVATE_FILL_DECISION_LIMIT {
        return Err(Error::Capacity);
    }
    Ok(encoded)
}

fn decode(tenant: &TenantId, job: &JobId, bytes: &[u8]) -> Result<FillData, Error> {
    let envelope: FillEnvelope = serde_json::from_slice(bytes).map_err(|_| Error::Corrupt)?;
    let request =
        Digest::parse(envelope.data.request_digest.clone()).map_err(|_| Error::Corrupt)?;
    let serialized =
        Zeroizing::new(serde_json::to_string(&envelope.data).map_err(|_| Error::Corrupt)?);
    let canonical = CanonicalJson::parse(&serialized).map_err(|_| Error::Corrupt)?;
    if envelope.schema != "private-fill-authorization/v1"
        || envelope.sha256 != Digest::of(canonical.as_str().as_bytes()).as_str()
        || envelope.binding != fill_binding(tenant, job, &request)?.as_str()
    {
        return Err(Error::Corrupt);
    }
    Ok(envelope.data)
}

fn capacity(
    store: &JobStore,
    tx: &Transaction<'_>,
    tenant: &TenantId,
    job: &JobId,
    policy: PrivateAuditPolicy,
    delta: u64,
) -> Result<(), Error> {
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
        .is_none_or(|v| v > policy.global_bytes)
        || local
            .checked_add(delta)
            .is_none_or(|v| v > policy.tenant_bytes)
        || job_bytes
            .checked_add(delta)
            .is_none_or(|v| v > policy.job_bytes)
        || global_rows
            .checked_add(1)
            .is_none_or(|v| v > policy.global_rows)
        || local_rows
            .checked_add(1)
            .is_none_or(|v| v > policy.tenant_rows)
    {
        return Err(Error::Capacity);
    }
    storage_capacity(tx, &store.policy, tenant, delta)
}

pub(super) fn record(
    store: &JobStore,
    tx: &Transaction<'_>,
    context: RecordContext<'_>,
    request: &SuggestionFillRequest,
) -> Result<(), Error> {
    let RecordContext {
        tenant,
        job,
        input,
        audit_policy,
        now,
    } = context;
    audit_policy.validate()?;
    let preview: Option<(String, String, String, String, i64, bool)> = tx
        .query_row(
            include_str!("../../sql/portable/audit_fill_preview.sql"),
            params![request.preview_job.as_str(), tenant.as_str()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((state, operation, preview_input, execution, expires, preview_only)) = preview else {
        return Err(Error::SuggestionConflict);
    };
    if state != "succeeded"
        || operation != "fill"
        || preview_input != input.as_str()
        || expires <= now
        || request.mode == SuggestionFillMode::Automatic && preview_only
    {
        return Err(
            if request.mode == SuggestionFillMode::Automatic && preview_only {
                Error::SuggestionBudget
            } else {
                Error::SuggestionConflict
            },
        );
    }
    let execution = Digest::parse(execution).map_err(|_| Error::Corrupt)?;
    let (candidates, prompt_version, suggestion_digest) = evaluation_candidates(
        verified_evaluations(tx, tenant, &request.preview_job, now)?,
        &request.policy,
    )?;
    let mut stored = Vec::with_capacity(request.decisions.len());
    let mut values_hash = Sha256::new();
    values_hash.update(b"private-fill-values/v1");
    for decision in &request.decisions {
        let candidate = candidates
            .get(&decision.tag)
            .ok_or(Error::SuggestionConflict)?;
        let suggested = candidate
            .value
            .as_deref()
            .ok_or(Error::SuggestionConflict)?;
        let exact = suggested == decision.final_value.as_str();
        let source = match request.mode {
            SuggestionFillMode::Automatic
                if exact
                    && candidate.automatic_eligible
                    && !candidate.high_risk
                    && !candidate.confirmation_required =>
            {
                FinalValueSource::Llm
            }
            SuggestionFillMode::Automatic => return Err(Error::SuggestionConflict),
            SuggestionFillMode::Confirmed if exact => FinalValueSource::Llm,
            SuggestionFillMode::Confirmed => FinalValueSource::User,
        };
        let final_digest = Digest::of(decision.final_value.as_bytes());
        let candidate_digest = Digest::of(suggested.as_bytes());
        for value in [
            decision.tag.as_bytes(),
            final_digest.as_str().as_bytes(),
            candidate_digest.as_str().as_bytes(),
            source.as_str().as_bytes(),
        ] {
            values_hash.update((value.len() as u64).to_be_bytes());
            values_hash.update(value);
        }
        stored.push(StoredDecision {
            tag: decision.tag.clone(),
            final_value: decision.final_value.as_str().into(),
            final_digest: final_digest.as_str().into(),
            suggestion_digest: candidate_digest.as_str().into(),
            source: source.as_str().into(),
        });
    }
    let values_digest = Digest::parse(format!("{:x}", values_hash.finalize()))?;
    let data = FillData {
        preview_job_id: request.preview_job.as_str().into(),
        execution_digest: execution.as_str().into(),
        input_digest: input.as_str().into(),
        request_digest: request.request_digest().as_str().into(),
        suggestion_digest: suggestion_digest.as_str().into(),
        values_digest: values_digest.as_str().into(),
        policy_revision: request.policy.revision.clone(),
        policy_digest: request.policy.policy_digest.as_str().into(),
        component_digest: request.policy.component_digest.as_str().into(),
        prompt_version: prompt_version.clone(),
        mode: request.mode.as_str().into(),
        decisions: stored,
    };
    let body = encode(tenant, job, data)?;
    let stored_bytes = PRIVATE_FILL_METADATA
        .checked_add(body.len() as u64)
        .ok_or(Error::Capacity)?;
    capacity(store, tx, tenant, job, audit_policy, stored_bytes)?;
    if tx.execute(
        include_str!("../../sql/portable/audit_fill_insert.sql"),
        params![
            job.as_str(),
            tenant.as_str(),
            request.preview_job.as_str(),
            execution.as_str(),
            input.as_str(),
            request.request_digest().as_str(),
            suggestion_digest.as_str(),
            values_digest.as_str(),
            request.policy.revision,
            request.policy.policy_digest.as_str(),
            request.policy.component_digest.as_str(),
            prompt_version,
            request.mode.as_str(),
            body.as_slice(),
            to_i64(stored_bytes)?,
            now,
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
    request: &SuggestionFillRequest,
    now: i64,
) -> Result<(), Error> {
    let row: Option<(String, String, String, i64)> = tx
        .query_row(
            include_str!("../../sql/portable/audit_fill_existing.sql"),
            params![job, tenant.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    if !row.is_some_and(|(digest, _stored_input, state, expires)| {
        digest == request.request_digest().as_str()
            && matches!(state.as_str(), "authorized" | "consumed")
            && expires > now
    }) {
        return Err(Error::IdempotencyConflict);
    }
    Ok(())
}

pub(super) fn required(
    tx: &impl DatabaseSession,
    tenant: &TenantId,
    job: &JobId,
) -> Result<bool, Error> {
    Ok(tx.query_row(
        include_str!("../../sql/portable/audit_fill_required.sql"),
        params![job.as_str(), tenant.as_str()],
        |row| row.get::<_, u32>(0),
    )? > 0)
}

fn load_row(tx: &impl DatabaseSession, lease: &Lease) -> Result<Option<FillRow>, Error> {
    tx.query_row(
        include_str!("../../sql/portable/audit_fill_load.sql"),
        params![lease.id.as_str(), lease.tenant.as_str()],
        |row| {
            let reference = row.get_ref(11)?;
            let body = reference.as_blob()?;
            if body.len() > PRIVATE_FILL_DECISION_LIMIT {
                return Err(DbError::integral_value_out_of_range());
            }
            Ok(FillRow {
                preview_job: row.get(0)?,
                execution: row.get(1)?,
                input: row.get(2)?,
                request: row.get(3)?,
                suggestions: row.get(4)?,
                values: row.get(5)?,
                policy_revision: row.get(6)?,
                policy: row.get(7)?,
                component: row.get(8)?,
                prompt_version: row.get(9)?,
                mode: row.get(10)?,
                body: Zeroizing::new(body.to_vec()),
                stored: tokens(row, 12)?,
                state: row.get(13)?,
                expires: row.get(14)?,
            })
        },
    )
    .optional()
    .map_err(Error::from)
}

pub(super) fn load_authorization(
    tx: &impl DatabaseSession,
    lease: &Lease,
    now: i64,
) -> Result<Option<PrivateFillAuthorization>, Error> {
    let Some(row) = load_row(tx, lease)? else {
        return Ok(None);
    };
    if lease.operation != Operation::Fill
        || row.state != "authorized"
        || row.expires <= now
        || row.input != lease.input_digest.as_str()
        || row.stored != PRIVATE_FILL_METADATA + row.body.len() as u64
    {
        return Err(Error::SuggestionConflict);
    }
    let data = decode(&lease.tenant, &lease.id, &row.body)?;
    if data.preview_job_id != row.preview_job
        || data.execution_digest != row.execution
        || data.input_digest != row.input
        || data.request_digest != row.request
        || data.suggestion_digest != row.suggestions
        || data.values_digest != row.values
        || data.policy_revision != row.policy_revision
        || data.policy_digest != row.policy
        || data.component_digest != row.component
        || data.prompt_version != row.prompt_version
        || data.mode != row.mode
    {
        return Err(Error::Corrupt);
    }
    SuggestionFillMode::parse(&data.mode).map_err(|_| Error::Corrupt)?;
    Digest::parse(data.execution_digest).map_err(|_| Error::Corrupt)?;
    Digest::parse(data.suggestion_digest).map_err(|_| Error::Corrupt)?;
    Digest::parse(data.values_digest).map_err(|_| Error::Corrupt)?;
    Digest::parse(data.policy_digest).map_err(|_| Error::Corrupt)?;
    Digest::parse(data.component_digest).map_err(|_| Error::Corrupt)?;
    let request_digest = Digest::parse(data.request_digest).map_err(|_| Error::Corrupt)?;
    let mut llm = BTreeMap::new();
    let mut decisions = Vec::with_capacity(data.decisions.len());
    let mut tags = BTreeSet::new();
    for mut decision in data.decisions {
        if !tags.insert(decision.tag.clone()) || !valid_text(&decision.final_value) {
            return Err(Error::Corrupt);
        }
        let source = FinalValueSource::parse(&decision.source)?;
        let final_digest = Digest::parse(std::mem::take(&mut decision.final_digest))
            .map_err(|_| Error::Corrupt)?;
        let suggestion_digest = Digest::parse(std::mem::take(&mut decision.suggestion_digest))
            .map_err(|_| Error::Corrupt)?;
        if Digest::of(decision.final_value.as_bytes()) != final_digest {
            return Err(Error::Corrupt);
        }
        if source == FinalValueSource::Llm {
            llm.insert(decision.tag.clone(), decision.final_value.clone());
        }
        decisions.push(AuthorizedDecision {
            tag: std::mem::take(&mut decision.tag),
            final_digest,
            source,
        });
        decision.final_value.zeroize();
        let _ = suggestion_digest;
    }
    let llm_values_json = Zeroizing::new(serde_json::to_string(&llm).map_err(|_| Error::Corrupt)?);
    for value in llm.values_mut() {
        value.zeroize();
    }
    if llm_values_json.len() > PRIVATE_FILL_DECISION_LIMIT {
        return Err(Error::Corrupt);
    }
    Ok(Some(PrivateFillAuthorization {
        tenant: lease.tenant.clone(),
        job: lease.id.clone(),
        attempt: lease.attempt,
        lease_token: lease.token.clone(),
        request_digest,
        input_digest: lease.input_digest.clone(),
        prompt_version: row.prompt_version,
        llm_values_json,
        decisions,
    }))
}

pub(super) fn consume(
    tx: &Transaction<'_>,
    lease: &Lease,
    proof: &ValidatedFillAuthorization,
    now: i64,
) -> Result<(), Error> {
    if proof.tenant != lease.tenant
        || proof.job != lease.id
        || proof.attempt != lease.attempt
        || proof.lease_token != lease.token
    {
        return Err(Error::SuggestionConflict);
    }
    if tx.execute(
        include_str!("../../sql/portable/audit_fill_consume.sql"),
        params![
            now,
            proof.report_digest.as_str(),
            lease.id.as_str(),
            lease.tenant.as_str(),
            proof.request_digest.as_str(),
            now,
        ],
    )? != 1
    {
        return Err(Error::SuggestionConflict);
    }
    Ok(())
}

pub(super) fn cleanup(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    tx.execute(include_str!("../../sql/portable/audit_gc_fill.sql"), [now])?;
    Ok(())
}
