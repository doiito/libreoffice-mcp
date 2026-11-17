use super::*;
use lomcp_workspace::RemovedCasSource;

struct Import {
    size: u64,
    alias: Option<InboxName>,
    phase: String,
    can_abandon: bool,
}
impl JobStore {
    /// Caller holds the workspace-wide import gate, including across stores.
    pub(super) fn import_remote_template(
        &self,
        tenant: &TenantId,
        alias: &InboxName,
        bytes: &[u8],
        max_bytes: usize,
    ) -> Result<Digest, Error> {
        match self.resolve_template(tenant, alias) {
            Ok(digest) => {
                self.workspace
                    .tenant(tenant)?
                    .read_cas(&digest, max_bytes)?;
                return Ok(digest);
            }
            Err(Error::NotFound) => (),
            Err(error) => return Err(error),
        }
        let previous: Option<String> = self
            .connection()?
            .query_row(
                "SELECT digest FROM cas_import_sources WHERE tenant=?1 AND alias=?2",
                params![tenant.as_str(), alias.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(digest) = previous {
            let digest = Digest::parse(digest)?;
            if self.resume_remote_cas(
                tenant,
                &digest,
                None,
                &IoBudget::new(Duration::from_secs(60)),
            )? {
                return self.resolve_template(tenant, alias);
            }
        }
        if bytes.len() > max_bytes {
            return Err(lomcp_workspace::Error::TooLarge.into());
        }
        let digest = Digest::of(bytes);
        let size = bytes.len() as u64;
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let registered: Option<i64> = tx
            .query_row(
                "SELECT size FROM cas_objects WHERE tenant=?1 AND digest=?2",
                params![tenant.as_str(), digest.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        let pending:Option<(i64,i64)>=tx.query_row("SELECT size,escrow_bytes FROM storage_publications WHERE kind='cas' AND tenant=?1 AND id=?2",params![tenant.as_str(),digest.as_str()],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        if registered.is_some_and(|v| v != size as i64)
            || pending.is_some_and(|(v, _)| v != size as i64)
        {
            return Err(Error::Corrupt);
        }
        let has_source: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM cas_import_sources WHERE tenant=?1 AND digest=?2)",
            params![tenant.as_str(), digest.as_str()],
            |r| r.get(0),
        )?;
        if registered.is_none() && !has_source {
            let escrow = size.checked_mul(2).ok_or(Error::Capacity)?;
            let prior = pending.map_or(0, |(size, escrow)| size.max(escrow)) as u64;
            if escrow > prior {
                storage_capacity(&tx, &self.policy, tenant, escrow - prior)?;
            }
            if pending.is_none() {
                publication_capacity(&tx)?;
                tx.execute("INSERT INTO storage_publications(kind,id,tenant,digest,size,owner,created_at,escrow_bytes) VALUES('cas',?1,?2,?1,?3,?4,?5,?6)",params![digest.as_str(),tenant.as_str(),to_i64(size)?,self.owner,self.now()?,to_i64(escrow)?])?;
            } else {
                tx.execute("UPDATE storage_publications SET escrow_bytes=?3 WHERE kind='cas' AND tenant=?1 AND id=?2",params![tenant.as_str(),digest.as_str(),to_i64(escrow)?])?;
            }
            tx.execute("INSERT INTO cas_import_sources(tenant,digest,alias,phase,can_abandon) VALUES(?1,?2,?3,'staging',?4)",params![tenant.as_str(),digest.as_str(),alias.as_str(),pending.is_none()])?;
        }
        commit_transaction(tx)?;
        drop(connection);
        if pending.is_some() || registered.is_none() {
            if !self.resume_remote_cas(
                tenant,
                &digest,
                Some(bytes),
                &IoBudget::new(Duration::from_secs(60)),
            )? {
                return Err(Error::Corrupt);
            }
        } else {
            self.workspace
                .tenant(tenant)?
                .read_cas(&digest, max_bytes)?;
        }
        self.bind_cas_alias(tenant, alias, &digest)?;
        self.resolve_template(tenant, alias)
    }

    fn bind_cas_alias(
        &self,
        tenant: &TenantId,
        alias: &InboxName,
        digest: &Digest,
    ) -> Result<(), Error> {
        self.connection()?.execute(
            include_str!("../../../sql/portable/alias_insert_if_absent.sql"),
            params![
                tenant.as_str(),
                alias.as_str(),
                digest.as_str(),
                self.now()?,
                tenant.as_str(),
                alias.as_str()
            ],
        )?;
        Ok(())
    }
    /// Resolves one registered journal row. False means the proven pre-upload
    /// staging operation was abandoned, with its local bytes durably removed.
    pub(super) fn resume_remote_cas(
        &self,
        tenant: &TenantId,
        digest: &Digest,
        provided: Option<&[u8]>,
        budget: &IoBudget,
    ) -> Result<bool, Error> {
        let pending:Option<(i64,i64)>=self.connection()?.query_row("SELECT size,escrow_bytes FROM storage_publications WHERE kind='cas' AND tenant=?1 AND id=?2",params![tenant.as_str(),digest.as_str()],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((size, old_escrow)) = pending else {
            return Ok(true);
        };
        let size = to_u64(size)?;
        if size > 50 * 1024 * 1024 {
            return Err(Error::Corrupt);
        }
        if let Some(bytes) = provided
            && (bytes.len() as u64 != size || &Digest::of(bytes) != digest)
        {
            return Err(lomcp_workspace::Error::Integrity.into());
        }
        let source:Option<(Option<String>,String,bool)>=self.connection()?.query_row("SELECT alias,phase,can_abandon FROM cas_import_sources WHERE tenant=?1 AND digest=?2",params![tenant.as_str(),digest.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let workspace = self.workspace.tenant_with_budget(tenant, budget)?;
        let remote = workspace.read_cas(digest, size as usize);
        let import = source
            .map(|(alias, phase, can_abandon)| {
                Ok::<_, Error>(Import {
                    size,
                    alias: alias.map(InboxName::parse).transpose()?,
                    phase,
                    can_abandon,
                })
            })
            .transpose()?;
        if remote
            .as_ref()
            .is_ok_and(|bytes| bytes.len() as u64 == size)
        {
            self.commit_cas_import(tenant, digest, size, import.as_ref())?;
            if import.is_some() {
                let removed = workspace.remove_cas_source(digest)?;
                self.finish_cas_source(tenant, &removed)?;
            } else {
                self.connection()?.execute(
                    "DELETE FROM storage_publications WHERE kind='cas' AND tenant=?1 AND id=?2",
                    params![tenant.as_str(), digest.as_str()],
                )?;
            }
            return Ok(true);
        }
        if !matches!(remote,Err(lomcp_workspace::Error::Io(ref error)) if error.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(remote
                .err()
                .unwrap_or(lomcp_workspace::Error::Integrity)
                .into());
        }
        if import.is_none() {
            // Only legacy v4 rows lack a journaled source. Adopt exact known
            // bytes from the request or the operator's fixed recovery inbox.
            let supplied = if let Some(bytes) = provided {
                bytes.to_vec()
            } else {
                let name = InboxName::parse(format!("recover_{digest}.docx"))?;
                workspace
                    .read_inbox(&name, size as usize)
                    .map_err(|_| lomcp_workspace::Error::StorageUncertain)?
            };
            if supplied.len() as u64 != size || Digest::of(&supplied) != *digest {
                return Err(lomcp_workspace::Error::Integrity.into());
            }
            let escrow = size * 2;
            let mut connection = self.connection()?;
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let extra = escrow.saturating_sub(size.max(to_u64(old_escrow)?));
            if extra > 0 {
                storage_capacity(&tx, &self.policy, tenant, extra)?;
            }
            tx.execute("UPDATE storage_publications SET escrow_bytes=?3 WHERE kind='cas' AND tenant=?1 AND id=?2",params![tenant.as_str(),digest.as_str(),to_i64(escrow)?])?;
            tx.execute("INSERT INTO cas_import_sources(tenant,digest,phase,can_abandon) VALUES(?1,?2,'staging',0)",params![tenant.as_str(),digest.as_str()])?;
            commit_transaction(tx)?;
            drop(connection);
            return self.resume_remote_cas(tenant, digest, Some(&supplied), budget);
        }
        let import = import.ok_or(Error::Corrupt)?;
        let local = workspace.read_cas_source(digest, size as usize);
        let bytes = match (provided, local) {
            (_, Ok(bytes)) if bytes.len() as u64 == import.size => bytes,
            (Some(bytes), _) => {
                workspace.remove_cas_source(digest)?;
                bytes.to_vec()
            }
            (None, _) if import.phase == "staging" && import.can_abandon => {
                let removed = workspace.remove_cas_source(digest)?;
                if !self.workspace.owns_cas_source_removal(tenant, &removed) {
                    return Err(Error::Corrupt);
                }
                let mut connection = self.connection()?;
                let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let registered: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM cas_objects WHERE tenant=?1 AND digest=?2)",
                    params![tenant.as_str(), digest.as_str()],
                    |r| r.get(0),
                )?;
                if registered {
                    return Err(Error::Corrupt);
                }
                tx.execute(
                    "DELETE FROM storage_publications WHERE kind='cas' AND tenant=?1 AND id=?2",
                    params![tenant.as_str(), digest.as_str()],
                )?;
                commit_transaction(tx)?;
                return Ok(false);
            }
            _ => return Err(lomcp_workspace::Error::StorageUncertain.into()),
        };
        let staged = workspace.stage_cas_source(&bytes, size as usize)?;
        if !self.workspace.owns_cas_source(tenant, &staged)
            || staged.digest() != digest
            || staged.size() != size
        {
            return Err(Error::Corrupt);
        }
        self.connection()?.execute("UPDATE cas_import_sources SET phase='ready' WHERE tenant=?1 AND digest=?2 AND phase<>'committed'",params![tenant.as_str(),digest.as_str()])?;
        workspace.put_cas(&bytes, size as usize)?;
        self.commit_cas_import(tenant, digest, size, Some(&import))?;
        let removed = workspace.remove_cas_source(digest)?;
        self.finish_cas_source(tenant, &removed)?;
        Ok(true)
    }

    fn commit_cas_import(
        &self,
        tenant: &TenantId,
        digest: &Digest,
        size: u64,
        source: Option<&Import>,
    ) -> Result<(), Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let registered: Option<i64> = tx
            .query_row(
                "SELECT size FROM cas_objects WHERE tenant=?1 AND digest=?2",
                params![tenant.as_str(), digest.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if registered.is_some_and(|old| old != size as i64) {
            return Err(Error::Corrupt);
        }
        tx.execute(
            include_str!("../../../sql/portable/cas_insert_if_absent.sql"),
            params![
                tenant.as_str(),
                digest.as_str(),
                to_i64(size)?,
                self.now()?,
                tenant.as_str(),
                digest.as_str()
            ],
        )?;
        if let Some(source) = source {
            if let Some(alias) = &source.alias {
                tx.execute(
                    include_str!("../../../sql/portable/alias_insert_if_absent.sql"),
                    params![
                        tenant.as_str(),
                        alias.as_str(),
                        digest.as_str(),
                        self.now()?,
                        tenant.as_str(),
                        alias.as_str()
                    ],
                )?;
            }
            tx.execute(
                "UPDATE cas_import_sources SET phase='committed' WHERE tenant=?1 AND digest=?2",
                params![tenant.as_str(), digest.as_str()],
            )?;
        }
        commit_transaction(tx)?;
        Ok(())
    }
    fn finish_cas_source(
        &self,
        tenant: &TenantId,
        receipt: &RemovedCasSource,
    ) -> Result<(), Error> {
        if !self.workspace.owns_cas_source_removal(tenant, receipt) {
            return Err(Error::Invalid("CAS source removal"));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ready:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM cas_import_sources s JOIN cas_objects c ON c.tenant=s.tenant AND c.digest=s.digest WHERE s.tenant=?1 AND s.digest=?2 AND s.phase='committed')",params![tenant.as_str(),receipt.digest().as_str()],|r|r.get(0))?;
        if !ready {
            return Err(Error::Corrupt);
        }
        tx.execute(
            "DELETE FROM storage_publications WHERE kind='cas' AND tenant=?1 AND id=?2",
            params![tenant.as_str(), receipt.digest().as_str()],
        )?;
        commit_transaction(tx)?;
        Ok(())
    }
}
