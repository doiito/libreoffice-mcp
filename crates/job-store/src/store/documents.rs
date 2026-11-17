//! Persistent named files and admission-time immutable input pins.
use super::*;
use lomcp_workspace::{ArtifactId, DocumentId, DocumentName};

type DocumentRow = (String, String, i64, i64, i64, String, String, i64, String);
type WriteRow = (String, Option<String>, Option<String>, Option<i64>);
type InputRow = (String, String, i64, String, Option<String>, Option<i64>);
const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const DOC_SELECT: &str = "SELECT d.id,d.name,d.revision,d.created_at,d.updated_at,a.id,a.digest,a.size,a.media_type FROM documents d JOIN artifacts a ON a.id=d.artifact_id AND a.tenant=d.tenant WHERE d.tenant=?1";

fn document_row(row: &DatabaseRow<'_>) -> Result<DocumentRow, DbError> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}
fn view(row: DocumentRow) -> Result<DocumentView, Error> {
    let (id, name, revision, created_at, updated_at, artifact, digest, size, media_type) = row;
    if revision < 1 || media_type != DOCX {
        return Err(Error::Corrupt);
    }
    Ok(DocumentView {
        id: DocumentId::parse(id)?,
        name: DocumentName::parse(name)?,
        revision: to_u64(revision)?,
        created_at,
        updated_at,
        artifact: ArtifactView {
            id: ArtifactId::parse(artifact)?,
            digest: Digest::parse(digest)?,
            size: to_u64(size)?,
            media_type,
        },
    })
}
fn find_document(
    db: &impl DatabaseSession,
    tenant: &TenantId,
    selector: &str,
    value: &str,
) -> Result<DocumentView, Error> {
    let sql = format!(
        "{DOC_SELECT} AND {selector}=?2 AND NOT EXISTS(SELECT 1 FROM artifact_deletions x WHERE x.id=a.id)"
    );
    view(
        db.query_row(&sql, params![tenant.as_str(), value], document_row)
            .optional()?
            .ok_or(Error::NotFound)?,
    )
}
pub(super) fn check_intent(db: &impl DatabaseSession, job: &str, hash: &str) -> Result<(), Error> {
    let old: Option<String> = db
        .query_row(
            include_str!("../../sql/portable/native_intent_lookup.sql"),
            [job],
            |r| r.get(0),
        )
        .optional()?;
    if old.as_deref() != Some(hash) {
        return Err(Error::IdempotencyConflict);
    }
    Ok(())
}
pub(super) fn public_artifact(
    db: &impl DatabaseSession,
    tenant: &TenantId,
    id: &ArtifactId,
    now: i64,
) -> Result<ArtifactView, Error> {
    let row:Option<(String,i64,String)>=db.query_row("SELECT a.digest,a.size,a.media_type FROM artifacts a JOIN jobs j ON j.id=a.job_id AND j.tenant=a.tenant
        WHERE a.tenant=?1 AND a.id=?2 AND NOT EXISTS(SELECT 1 FROM artifact_deletions x WHERE x.id=a.id)
        AND (EXISTS(SELECT 1 FROM documents d WHERE d.tenant=a.tenant AND d.artifact_id=a.id)
          OR (a.expires_at>?3 AND j.result_expires_at>?3 AND j.state='succeeded'))",
        params![tenant.as_str(),id.as_str(),now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let (digest, size, media_type) = row.ok_or(Error::NotFound)?;
    Ok(ArtifactView {
        id: id.clone(),
        digest: Digest::parse(digest)?,
        size: to_u64(size)?,
        media_type,
    })
}
pub(super) fn resolve_input(
    db: &impl DatabaseSession,
    tenant: &TenantId,
    source: &InputRef,
    now: i64,
) -> Result<(Digest, Option<SourceSnapshot>), Error> {
    let snapshot = match source {
        InputRef::Empty => return Ok((Digest::of(b""), None)),
        InputRef::Cas(digest) => {
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM cas_objects WHERE tenant=?1 AND digest=?2)",
                params![tenant.as_str(), digest.as_str()],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(Error::NotFound);
            }
            return Ok((digest.clone(), None));
        }
        InputRef::Content(digest) => {
            let cas: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM cas_objects WHERE tenant=?1 AND digest=?2)",
                params![tenant.as_str(), digest.as_str()],
                |r| r.get(0),
            )?;
            if cas {
                return Ok((digest.clone(), None));
            }
            let id:Option<String>=db.query_row("SELECT a.id FROM artifacts a JOIN jobs j ON j.id=a.job_id AND j.tenant=a.tenant WHERE a.tenant=?1 AND a.digest=?2 AND a.media_type=?3
                AND NOT EXISTS(SELECT 1 FROM artifact_deletions x WHERE x.id=a.id)
                AND (EXISTS(SELECT 1 FROM documents d WHERE d.tenant=a.tenant AND d.artifact_id=a.id) OR (a.expires_at>?4 AND j.state='succeeded' AND j.result_expires_at>?4))
                ORDER BY EXISTS(SELECT 1 FROM documents d WHERE d.artifact_id=a.id) DESC,a.id LIMIT 1",params![tenant.as_str(),digest.as_str(),DOCX,now],|r|r.get(0)).optional()?;
            SourceSnapshot {
                artifact: public_artifact(
                    db,
                    tenant,
                    &ArtifactId::parse(id.ok_or(Error::NotFound)?)?,
                    now,
                )?,
                document_id: None,
                revision: None,
            }
        }
        InputRef::Artifact(id) => SourceSnapshot {
            artifact: public_artifact(db, tenant, id, now)?,
            document_id: None,
            revision: None,
        },
        InputRef::Document(id) => {
            let doc = find_document(db, tenant, "d.id", id.as_str())?;
            SourceSnapshot {
                artifact: doc.artifact,
                document_id: Some(doc.id),
                revision: Some(doc.revision),
            }
        }
    };
    if snapshot.artifact.media_type != DOCX {
        return Err(Error::Invalid("DOCX input media type"));
    }
    Ok((snapshot.artifact.digest.clone(), Some(snapshot)))
}
pub(super) fn check_target(
    db: &impl DatabaseSession,
    tenant: &TenantId,
    target: &WriteTarget,
) -> Result<(), Error> {
    match target {
        WriteTarget::New(name) => {
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM documents WHERE tenant=?1 AND name_key=?2)",
                params![tenant.as_str(), name.key()],
                |r| r.get(0),
            )?;
            if exists {
                return Err(Error::DocumentConflict);
            }
        }
        WriteTarget::Save {
            id,
            expected_revision,
        } => {
            if !(1..i64::MAX as u64).contains(expected_revision) {
                return Err(Error::Invalid("document revision"));
            }
            let doc = find_document(db, tenant, "d.id", id.as_str())?;
            if doc.revision != *expected_revision {
                return Err(Error::DocumentConflict);
            }
        }
    }
    Ok(())
}
pub(super) fn record_admission(
    tx: &Transaction<'_>,
    tenant: &TenantId,
    id: &JobId,
    hash: &str,
    admission: &NativeAdmission,
    source: Option<SourceSnapshot>,
) -> Result<(), Error> {
    tx.execute(
        include_str!("../../sql/portable/native_intent_insert.sql"),
        params![
            id.as_str(),
            hash,
            match admission.source {
                InputRef::Empty => "empty",
                InputRef::Cas(_) => "cas",
                InputRef::Content(_) =>
                    if source.is_some() {
                        "artifact"
                    } else {
                        "cas"
                    },
                InputRef::Artifact(_) => "artifact",
                InputRef::Document(_) => "document",
            }
        ],
    )?;
    if let Some(source) = source {
        tx.execute(
            include_str!("../../sql/portable/job_input_insert.sql"),
            params![
                id.as_str(),
                tenant.as_str(),
                source.artifact.id.as_str(),
                source.document_id.as_ref().map(DocumentId::as_str),
                source.revision.map(to_i64).transpose()?
            ],
        )?;
    }
    match &admission.target {
        Some(WriteTarget::New(name)) => {
            tx.execute(
                include_str!("../../sql/portable/document_write_new.sql"),
                params![id.as_str(), name.as_str(), name.key()],
            )?;
        }
        Some(WriteTarget::Save {
            id: target,
            expected_revision,
        }) => {
            tx.execute(
                include_str!("../../sql/portable/document_write_save.sql"),
                params![id.as_str(), target.as_str(), to_i64(*expected_revision)?],
            )?;
        }
        None => (),
    }
    Ok(())
}
pub(super) fn commit_document(
    tx: &Transaction<'_>,
    lease: &Lease,
    artifact: Option<&PublishedArtifact>,
    allow_write: bool,
    now: i64,
) -> Result<Option<DocumentView>, Error> {
    let target: Option<WriteRow> = tx
        .query_row(
            include_str!("../../sql/portable/document_write_lookup.sql"),
            [lease.id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((kind, name, id, revision)) = target else {
        return Ok(None);
    };
    if !allow_write || lease.operation != Operation::Document {
        return Err(Error::Invalid("document completion"));
    }
    let artifact = artifact.ok_or(Error::Invalid("document artifact"))?;
    let target = match kind.as_str() {
        "new" => WriteTarget::New(DocumentName::parse(name.ok_or(Error::Corrupt)?)?),
        "save" => WriteTarget::Save {
            id: DocumentId::parse(id.ok_or(Error::Corrupt)?)?,
            expected_revision: to_u64(revision.ok_or(Error::Corrupt)?)?,
        },
        _ => return Err(Error::Corrupt),
    };
    check_target(tx, &lease.tenant, &target)?;
    let id = match target {
        WriteTarget::New(name) => {
            let id = DocumentId::parse(format!(
                "doc_{}",
                lease
                    .id
                    .as_str()
                    .strip_prefix("job_")
                    .ok_or(Error::Corrupt)?
            ))?;
            tx.execute("INSERT INTO documents(id,tenant,name,name_key,artifact_id,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,1,?6,?6)",
                params![id.as_str(),lease.tenant.as_str(),name.as_str(),name.key(),artifact.id().as_str(),now])?;
            id
        }
        WriteTarget::Save {
            id,
            expected_revision,
        } => {
            let changed=tx.execute("UPDATE documents SET artifact_id=?1,revision=revision+1,updated_at=?2 WHERE tenant=?3 AND id=?4 AND revision=?5",
                params![artifact.id().as_str(),now,lease.tenant.as_str(),id.as_str(),to_i64(expected_revision)?])?;
            if changed != 1 {
                return Err(Error::DocumentConflict);
            }
            id
        }
    };
    Ok(Some(find_document(tx, &lease.tenant, "d.id", id.as_str())?))
}

impl JobStore {
    /// Check immutable intent before resolving mutable document heads or inbox aliases.
    pub fn peek_native(&self, request: &Submission) -> Result<Option<Enqueued>, Error> {
        let Some(key) = &request.idempotency_key else {
            return Ok(None);
        };
        if key.is_empty() || key.len() > 128 || !key.bytes().all(|c| c.is_ascii_graphic()) {
            return Err(Error::Invalid("idempotency key"));
        }
        let db = self.connection()?;
        let binding:Option<(String,String)>=db.query_row("SELECT request_hash,job_id FROM dedupe WHERE tenant=?1 AND \"key\"=?2 AND expires_at>?3",params![request.tenant.as_str(),key,self.now()?],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((hash, id)) = binding else {
            return Ok(None);
        };
        if hash != request_hash(request) {
            return Err(Error::IdempotencyConflict);
        }
        check_intent(&db, &id, &hash)?;
        Ok(Some(Enqueued {
            id: JobId::parse(id)?,
            reused: true,
        }))
    }
    pub fn enqueue_native(
        &self,
        request: Submission,
        admission: NativeAdmission,
    ) -> Result<Enqueued, Error> {
        self.enqueue_inner(request, Some(admission), None, None)
    }
    /// Admit a new immutable-output fill whose LLM values were selected from a
    /// completed, privately audited preview. This route never accepts a save
    /// target, so the shared template cannot be changed.
    pub fn enqueue_suggested_fill(
        &self,
        request: Submission,
        admission: NativeAdmission,
        authorization: SuggestionFillRequest,
        audit_policy: PrivateAuditPolicy,
    ) -> Result<Enqueued, Error> {
        self.enqueue_inner(
            request,
            Some(admission),
            Some((authorization, audit_policy)),
            None,
        )
    }

    pub fn enqueue_suggestion_preview(
        &self,
        request: Submission,
        admission: NativeAdmission,
        private: PrivateSuggestionRequest,
        audit_policy: PrivateAuditPolicy,
    ) -> Result<Enqueued, Error> {
        self.enqueue_inner(
            request,
            Some(admission),
            None,
            Some((private, audit_policy)),
        )
    }
    pub fn open_document(&self, tenant: &TenantId, id: &DocumentId) -> Result<DocumentView, Error> {
        {
            let db = self.connection()?;
            find_document(&db, tenant, "d.id", id.as_str())
        }
    }
    pub fn open_document_named(
        &self,
        tenant: &TenantId,
        name: &DocumentName,
    ) -> Result<DocumentView, Error> {
        {
            let db = self.connection()?;
            find_document(&db, tenant, "d.name_key", &name.key())
        }
    }
    pub fn list_documents(
        &self,
        tenant: &TenantId,
        after: Option<&DocumentId>,
        limit: u32,
    ) -> Result<Vec<DocumentView>, Error> {
        if !(1..=100).contains(&limit) {
            return Err(Error::Invalid("page limit"));
        }
        let db = self.connection()?;
        let mut query = db.prepare(&format!("{DOC_SELECT} AND d.id>?2 ORDER BY d.id LIMIT ?3"))?;
        query
            .query_map(
                params![tenant.as_str(), after.map_or("", DocumentId::as_str), limit],
                document_row,
            )?
            .map(|row| view(row?))
            .collect()
    }
    pub fn job_input(&self, lease: &Lease) -> Result<Option<SourceSnapshot>, Error> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        fence(&tx, lease, &self.owner, self.now()?)?;
        let row:Option<InputRow>=tx.query_row("SELECT a.id,a.digest,a.size,a.media_type,i.source_document_id,i.source_revision FROM job_inputs i JOIN artifacts a ON a.id=i.artifact_id AND a.tenant=i.tenant WHERE i.job_id=?1 AND i.tenant=?2 AND NOT EXISTS(SELECT 1 FROM artifact_deletions x WHERE x.id=a.id)",params![lease.id.as_str(),lease.tenant.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?;
        let kind: Option<String> = tx
            .query_row(
                "SELECT input_kind FROM native_intents WHERE job_id=?1",
                [lease.id.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        let expected_artifact = kind
            .as_deref()
            .is_some_and(|v| matches!(v, "artifact" | "document"));
        if row.is_some() != expected_artifact {
            return Err(Error::Corrupt);
        }
        let result = row
            .map(|(id, digest, size, media_type, doc, rev)| {
                Ok::<_, Error>(SourceSnapshot {
                    artifact: ArtifactView {
                        id: ArtifactId::parse(id)?,
                        digest: Digest::parse(digest)?,
                        size: to_u64(size)?,
                        media_type,
                    },
                    document_id: doc.map(DocumentId::parse).transpose()?,
                    revision: rev.map(to_u64).transpose()?,
                })
            })
            .transpose()?;
        commit_transaction(tx)?;
        Ok(result)
    }
    /// Native completion can also atomically commit an admitted document write.
    pub fn succeed_native(
        &self,
        lease: &Lease,
        result: &CanonicalJson,
        artifact: Option<&PublishedArtifact>,
        media_type: &str,
    ) -> Result<(), Error> {
        self.finish_success(lease, result, artifact, media_type, true, None)
    }
    /// Load lease-bound private LLM values. The opaque handle cannot be
    /// serialized or cloned and is accepted only by authorized completion.
    pub fn private_fill_authorization(
        &self,
        lease: &Lease,
    ) -> Result<Option<PrivateFillAuthorization>, Error> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let now = self.now()?;
        fence(&tx, lease, &self.owner, now)?;
        let result = private_fill::load_authorization(&tx, lease, now)?;
        commit_transaction(tx)?;
        Ok(result)
    }

    /// Load the lease-bound private preview request after fencing the worker.
    pub fn private_suggestion_input(
        &self,
        lease: &Lease,
    ) -> Result<Option<PrivateSuggestionInput>, Error> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let now = self.now()?;
        fence(&tx, lease, &self.owner, now)?;
        let result = private_preview::load(&tx, lease, now)?;
        commit_transaction(tx)?;
        Ok(result)
    }
    /// Consume the validated provenance proof in the same transaction as the
    /// artifact and terminal job state.
    pub fn succeed_native_authorized(
        &self,
        lease: &Lease,
        result: &CanonicalJson,
        artifact: &PublishedArtifact,
        media_type: &str,
        authorization: &ValidatedFillAuthorization,
    ) -> Result<(), Error> {
        self.finish_success(
            lease,
            result,
            Some(artifact),
            media_type,
            true,
            Some(authorization),
        )
    }
}
