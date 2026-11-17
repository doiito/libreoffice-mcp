use super::*;
use lomcp_workspace::{ArtifactPlan, DeletedArtifact};
mod cas;
mod fences;
pub(super) use fences::has_object_fence;

impl JobStore {
    pub(super) fn initialize_storage(&self, budget: &IoBudget) -> Result<(), Error> {
        let config = self.workspace.storage_config();
        let fingerprint = config.fingerprint()?;
        let backend = config.backend();
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<(String,String,String,String)> = tx.query_row(
            "SELECT backend,fingerprint,deployment_id,phase FROM storage_identity WHERE singleton=1", [],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let (deployment, initializing) = if let Some((kind, hash, deployment, phase)) = existing {
            if kind != backend || hash != fingerprint.as_str() {
                return Err(lomcp_workspace::Error::StorageIdentity.into());
            }
            if ulid::Ulid::from_string(&deployment).is_err() {
                return Err(Error::Corrupt);
            }
            (deployment, phase == "initializing")
        } else {
            let populated: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM jobs UNION ALL SELECT 1 FROM cas_objects UNION ALL SELECT 1 FROM artifacts)", [], |r| r.get(0))?;
            if backend == "s3" && populated {
                return Err(lomcp_workspace::Error::StorageIdentity.into());
            }
            let deployment = ulid::Ulid::generate().to_string();
            tx.execute(
                "INSERT INTO storage_identity VALUES(1,?1,?2,?3,'initializing')",
                params![backend, fingerprint.as_str(), deployment],
            )?;
            (deployment, true)
        };
        commit_transaction(tx)?;
        drop(connection);
        self.workspace.claim_storage_with_budget(
            &deployment,
            &fingerprint,
            initializing,
            budget,
        )?;
        self.connection()?.execute(
            "UPDATE storage_identity SET phase='active' WHERE singleton=1",
            [],
        )?;
        Ok(())
    }

    /// Reserve before touching the byte backend. Publication identity is sealed
    /// by this workspace and bound to the current lease, not supplied by MCP.
    pub fn prepare_publication(&self, lease: &Lease, plan: &ArtifactPlan) -> Result<(), Error> {
        if !self.workspace.owns_plan(lease.tenant(), plan) || plan.size() > lease.reserve_bytes {
            return Err(Error::Invalid("publication plan"));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        fence(&tx, lease, &self.owner, now)?;
        suggestions::guard_success(&tx, lease, true)?;
        if has_object_fence(&tx, lease.tenant(), plan.id())? {
            return Err(Error::Invalid("fenced output identity"));
        }
        let escrow = if self.workspace.is_remote() {
            plan.size().max(lomcp_workspace::FENCE_RESERVE_BYTES)
        } else {
            plan.size()
        };
        if escrow > lease.reserve_bytes {
            return Err(Error::Capacity);
        }
        publication_capacity(&tx)?;
        tx.execute("INSERT INTO storage_publications(kind,id,tenant,digest,size,job_id,lease_token,owner,created_at,escrow_bytes) VALUES('artifact',?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![plan.id().as_str(),lease.tenant.as_str(),plan.digest().as_str(),to_i64(plan.size())?,lease.id.as_str(),lease.token,self.owner,now,to_i64(escrow)?])?;
        commit_transaction(tx)?;
        Ok(())
    }

    /// Only a backend-confirmed deletion may remove an abandoned reservation.
    pub fn discard_publication(
        &self,
        tenant: &TenantId,
        receipt: &DeletedArtifact,
    ) -> Result<(), Error> {
        if !self.workspace.owns_deletion(tenant, receipt) {
            return Err(Error::Invalid("deletion confirmation"));
        }
        if has_object_fence(&*self.connection()?, tenant, receipt.id())? {
            return Err(Error::Invalid("permanent object fence"));
        }
        self.connection()?.execute(
            "DELETE FROM storage_publications WHERE kind='artifact' AND tenant=?1 AND id=?2",
            params![tenant.as_str(), receipt.id().as_str()],
        )?;
        Ok(())
    }

    /// A failed SQLite commit can have an uncertain outcome. Recheck the
    /// registered artifact before cleanup, and fence completion durably before
    /// deleting an unregistered object. Never hold a DB writer over network I/O.
    pub fn abort_publication(
        &self,
        tenant: &TenantId,
        artifact: &PublishedArtifact,
    ) -> Result<bool, Error> {
        if !self.workspace.owns_publication(tenant, artifact) {
            return Err(Error::Invalid("publication receipt"));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let registered: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM artifacts WHERE tenant=?1 AND id=?2)",
            params![tenant.as_str(), artifact.id().as_str()],
            |r| r.get(0),
        )?;
        if registered {
            commit_transaction(tx)?;
            return Ok(false);
        }
        if has_object_fence(&tx, tenant, artifact.id())? {
            return Err(lomcp_workspace::Error::StorageUncertain.into());
        }
        let changed=tx.execute("UPDATE storage_publications SET state='aborting' WHERE kind='artifact' AND tenant=?1 AND id=?2 AND digest=?3 AND size=?4 AND owner=?5",
            params![tenant.as_str(),artifact.id().as_str(),artifact.digest().as_str(),to_i64(artifact.size())?,self.owner])?;
        if changed != 1 {
            return Err(Error::Invalid("missing publication reservation"));
        }
        commit_transaction(tx)?;
        drop(connection);
        let deleted = self
            .workspace
            .tenant(tenant)?
            .delete_artifact(artifact.id())?;
        self.discard_publication(tenant, &deleted)?;
        Ok(true)
    }

    /// First import is serialized inside this workspace; published aliases are
    /// common read-only templates and are never rebound by an MCP submission.
    pub fn import_template(
        &self,
        tenant: &TenantId,
        alias: &InboxName,
        bytes: &[u8],
        max_bytes: usize,
    ) -> Result<Digest, Error> {
        let _guard = self.workspace.lock_imports()?;
        if self.workspace.is_remote() {
            return self.import_remote_template(tenant, alias, bytes, max_bytes);
        }
        let workspace = self.workspace.tenant(tenant)?;
        match self.resolve_template(tenant, alias) {
            Ok(digest) => {
                workspace.read_cas(&digest, max_bytes)?;
                return Ok(digest);
            }
            Err(Error::NotFound) => (),
            Err(error) => return Err(error),
        }
        if bytes.len() > max_bytes {
            return Err(lomcp_workspace::Error::TooLarge.into());
        }
        let digest = Digest::of(bytes);
        let size = to_i64(bytes.len() as u64)?;
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = self.now()?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT size FROM cas_objects WHERE tenant=?1 AND digest=?2",
                params![tenant.as_str(), digest.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(old) = existing {
            if old != size {
                return Err(Error::Corrupt);
            }
        } else {
            let pending: Option<i64> = tx.query_row("SELECT size FROM storage_publications WHERE kind='cas' AND tenant=?1 AND id=?2",params![tenant.as_str(),digest.as_str()],|r|r.get(0)).optional()?;
            if let Some(old) = pending {
                if old != size {
                    return Err(Error::Corrupt);
                }
            } else {
                storage_capacity(&tx, &self.policy, tenant, bytes.len() as u64)?;
                publication_capacity(&tx)?;
                tx.execute("INSERT INTO storage_publications(kind,id,tenant,digest,size,owner,created_at) VALUES('cas',?1,?2,?1,?3,?4,?5)",params![digest.as_str(),tenant.as_str(),size,self.owner,now])?;
            }
        }
        commit_transaction(tx)?;
        drop(connection);
        if existing.is_some() {
            workspace.read_cas(&digest, max_bytes)?;
        } else {
            workspace.put_cas(bytes, max_bytes)?;
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            include_str!("../../sql/portable/cas_insert_if_absent.sql"),
            params![
                tenant.as_str(),
                digest.as_str(),
                size,
                now,
                tenant.as_str(),
                digest.as_str()
            ],
        )?;
        tx.execute(
            include_str!("../../sql/portable/alias_insert_if_absent.sql"),
            params![
                tenant.as_str(),
                alias.as_str(),
                digest.as_str(),
                now,
                tenant.as_str(),
                alias.as_str()
            ],
        )?;
        tx.execute(
            "DELETE FROM storage_publications WHERE kind='cas' AND tenant=?1 AND id=?2",
            params![tenant.as_str(), digest.as_str()],
        )?;
        let actual: String = tx.query_row(
            "SELECT digest FROM template_aliases WHERE tenant=?1 AND alias=?2",
            params![tenant.as_str(), alias.as_str()],
            |r| r.get(0),
        )?;
        commit_transaction(tx)?;
        Ok(Digest::parse(actual)?)
    }

    /// Resume CAS imports under the workspace gate, and outputs whose lease
    /// is no longer live. Missing bytes alone never release a reservation:
    /// either a permanent fence or a verified source must resolve the outcome.
    pub fn recover_publications(&self) -> Result<(), Error> {
        self.recover_publications_with_budget(&IoBudget::new(Duration::from_secs(60)))
    }
    pub fn recover_publications_with_budget(&self, budget: &IoBudget) -> Result<(), Error> {
        let _deadline = crate::database::MetadataDeadline::enter(budget);
        let _guard = self.workspace.lock_imports_with_budget(budget)?;
        let now = self.now()?;
        let mut rows: Vec<(String, String, String, String, i64, String, i64)> = {
            let connection = self.connection()?;
            let mut query = connection.prepare(
                "SELECT p.kind,p.id,p.tenant,p.digest,p.size,p.state,p.created_at FROM storage_publications p
                WHERE p.kind='cas' OR p.owner<>?1 OR NOT EXISTS(SELECT 1 FROM jobs j WHERE j.id=p.job_id AND j.state='running' AND j.lease_token=p.lease_token AND j.lease_until>?2)
                ORDER BY p.created_at,p.kind,p.tenant,p.id LIMIT 1001",
            )?;
            query
                .query_map(params![self.owner, now], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                })?
                .collect::<Result<_, _>>()?
        };
        if rows.len() > 1000 {
            return Err(Error::Capacity);
        }
        // Rotate after the last attempted row so a slow or broken object does
        // not consume every maintenance pass. Successful rows may disappear.
        let cursor = self
            .recovery_cursor
            .lock()
            .map_err(|_| Error::Corrupt)?
            .clone();
        if let Some(cursor) = cursor {
            let split = rows.partition_point(|(kind, id, tenant, _, _, _, created)| {
                (*created, kind.as_str(), tenant.as_str(), id.as_str())
                    <= (
                        cursor.0,
                        cursor.1.as_str(),
                        cursor.2.as_str(),
                        cursor.3.as_str(),
                    )
            });
            rows.rotate_left(split);
        }
        let mut unresolved = false;
        let mut recovery_error = None;
        for (kind, id, tenant, digest, size, state, created) in rows {
            self.workspace.check_io(budget)?;
            *self.recovery_cursor.lock().map_err(|_| Error::Corrupt)? =
                Some((created, kind.clone(), tenant.clone(), id.clone()));
            let tenant = TenantId::parse(tenant)?;
            let digest = Digest::parse(digest)?;
            let size = to_u64(size)?;
            if size > 512 * 1024 * 1024 {
                return Err(Error::Corrupt);
            }
            let workspace = self.workspace.tenant_with_budget(&tenant, budget)?;
            if kind == "cas" && self.workspace.is_remote() {
                if let Err(error) = self.resume_remote_cas(&tenant, &digest, None, budget) {
                    recovery_error.get_or_insert(error);
                }
                continue;
            }
            let artifact = if kind == "artifact" {
                Some(lomcp_workspace::ArtifactId::parse(&id)?)
            } else {
                None
            };
            let fenced = if self.workspace.is_remote()
                && let Some(id) = &artifact
            {
                let connection = self.connection()?;
                has_object_fence(&connection, &tenant, id)?
            } else {
                false
            };
            if fenced {
                let id = artifact.as_ref().ok_or(Error::Corrupt)?;
                if let Err(error) = self.recover_object_fence(&tenant, id, budget) {
                    recovery_error.get_or_insert(error);
                }
                continue;
            }
            let bytes = if let Some(artifact) = &artifact {
                workspace.read_artifact(artifact, &digest, size as usize)
            } else {
                workspace.read_cas(&digest, size as usize)
            };
            match bytes {
                Ok(bytes) if bytes.len() as u64 == size => {
                    if let Some(id) = artifact {
                        self.connection()?.execute("UPDATE storage_publications SET state='aborting' WHERE kind='artifact' AND tenant=?1 AND id=?2",params![tenant.as_str(),id.as_str()])?;
                        let receipt = workspace.delete_artifact(&id)?;
                        self.discard_publication(&tenant, &receipt)?;
                    } else {
                        let mut connection = self.connection()?;
                        let tx =
                            connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                        tx.execute(
                            include_str!("../../sql/portable/cas_insert_if_absent.sql"),
                            params![
                                tenant.as_str(),
                                digest.as_str(),
                                to_i64(size)?,
                                now,
                                tenant.as_str(),
                                digest.as_str()
                            ],
                        )?;
                        tx.execute("DELETE FROM storage_publications WHERE kind='cas' AND tenant=?1 AND id=?2",params![tenant.as_str(),id])?;
                        commit_transaction(tx)?;
                    }
                }
                Err(lomcp_workspace::Error::Io(error))
                    if error.kind() == std::io::ErrorKind::NotFound && state == "aborting" =>
                {
                    let receipt =
                        workspace.delete_artifact(artifact.as_ref().ok_or(Error::Corrupt)?)?;
                    self.discard_publication(&tenant, &receipt)?;
                }
                Err(lomcp_workspace::Error::Io(error))
                    if error.kind() == std::io::ErrorKind::NotFound
                        && !self.workspace.is_remote() =>
                {
                    self.connection()?.execute(
                        "DELETE FROM storage_publications WHERE kind=?1 AND tenant=?2 AND id=?3",
                        params![kind, tenant.as_str(), id],
                    )?;
                }
                _ if self.workspace.is_remote() && kind == "artifact" && state == "pending" => {
                    if let Err(error) = self.recover_object_fence(
                        &tenant,
                        artifact.as_ref().ok_or(Error::Corrupt)?,
                        budget,
                    ) {
                        recovery_error.get_or_insert(error);
                    }
                }
                _ => unresolved = true,
            }
        }
        if let Some(error) = recovery_error {
            return Err(error);
        }
        if unresolved {
            return Err(lomcp_workspace::Error::StorageUncertain.into());
        }
        Ok(())
    }
}

fn publication_capacity(tx: &Transaction<'_>) -> Result<(), Error> {
    let count: i64 = tx.query_row("SELECT count(*) FROM storage_publications", [], |r| {
        r.get(0)
    })?;
    if count >= 1000 {
        return Err(Error::Capacity);
    }
    Ok(())
}

pub(super) fn complete_publication(
    tx: &Transaction<'_>,
    lease: &Lease,
    artifact: &PublishedArtifact,
    required: bool,
) -> Result<(), Error> {
    if has_object_fence(tx, lease.tenant(), artifact.id())? {
        return Err(Error::Invalid("permanent object fence"));
    }
    let pending: Option<(String,i64,String,String,String)> = tx.query_row(
        "SELECT digest,size,job_id,lease_token,state FROM storage_publications WHERE kind='artifact' AND tenant=?1 AND id=?2",
        params![lease.tenant.as_str(),artifact.id().as_str()], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
    if let Some((digest, size, job, token, state)) = pending {
        if digest != artifact.digest().as_str()
            || to_u64(size)? != artifact.size()
            || job != lease.id.as_str()
            || token != lease.token
            || state != "pending"
        {
            return Err(Error::Invalid("publication reservation"));
        }
        tx.execute(
            "DELETE FROM storage_publications WHERE kind='artifact' AND tenant=?1 AND id=?2",
            params![lease.tenant.as_str(), artifact.id().as_str()],
        )?;
    } else if required {
        return Err(Error::Invalid("missing publication reservation"));
    }
    Ok(())
}
