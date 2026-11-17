use super::*;
use lomcp_workspace::{ArtifactId, FencePlan, FencedArtifact};

impl JobStore {
    /// Reserve and fence the metadata before any marker request. The original
    /// worker can no longer complete after this transaction commits.
    fn begin_object_fence(
        &self,
        tenant: &TenantId,
        id: &ArtifactId,
    ) -> Result<Option<FencePlan>, Error> {
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending: Option<(String, i64, i64, String, bool, String)> = tx
            .query_row(
                include_str!("../../../sql/portable/publication_lease.sql"),
                params![self.now()?, tenant.as_str(), id.as_str()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((digest, size, escrow, owner, live, state)) = pending else {
            return Ok(None);
        };
        if owner == self.owner && live {
            return Ok(None);
        }
        let registered: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM artifacts WHERE tenant=?1 AND id=?2)",
            params![tenant.as_str(), id.as_str()],
            |r| r.get(0),
        )?;
        if registered {
            return Err(Error::Corrupt);
        }
        if state == "aborting" && !has_object_fence(&tx, tenant, id)? {
            return Ok(None);
        }
        let deployment:String=tx.query_row("SELECT deployment_id FROM storage_identity WHERE singleton=1 AND backend='s3' AND phase='active'",[],|r|r.get(0))?;
        let digest = Digest::parse(digest)?;
        let plan = self
            .workspace
            .plan_fence(tenant, id, &digest, to_u64(size)?, &deployment)?;
        let existing:Option<(String,i64,String,i64)>=tx.query_row("SELECT original_digest,original_size,marker_digest,marker_size FROM object_fences WHERE tenant=?1 AND id=?2",params![tenant.as_str(),id.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        if let Some((old_digest, old_size, marker_digest, marker_size)) = existing {
            if old_digest != digest.as_str()
                || old_size != size
                || marker_digest != plan.marker_digest().as_str()
                || to_u64(marker_size)? != plan.marker_size()
            {
                return Err(Error::Corrupt);
            }
        } else {
            let (global, local): (i64, i64) = tx.query_row(
                include_str!("../../../sql/portable/fence_counts.sql"),
                [tenant.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if global >= 10000 || local >= 1000 {
                return Err(Error::Capacity);
            }
            let additional = plan.marker_size().saturating_sub(to_u64(size.max(escrow))?);
            if additional > 0 {
                storage_capacity(&tx, &self.policy, tenant, additional)?;
            }
            tx.execute("INSERT INTO object_fences(tenant,id,original_digest,original_size,marker_digest,marker_size,state,created_at,publication_kind) VALUES(?1,?2,?3,?4,?5,?6,'installing',?7,'artifact')",params![tenant.as_str(),id.as_str(),digest.as_str(),size,plan.marker_digest().as_str(),to_i64(plan.marker_size())?,self.now()?])?;
        }
        commit_transaction(tx)?;
        Ok(Some(plan))
    }
    pub(super) fn recover_object_fence(
        &self,
        tenant: &TenantId,
        id: &ArtifactId,
        budget: &IoBudget,
    ) -> Result<(), Error> {
        let Some(plan) = self.begin_object_fence(tenant, id)? else {
            return Ok(());
        };
        let receipt = self
            .workspace
            .tenant_with_budget(tenant, budget)?
            .install_fence(plan)?;
        self.finish_object_fence(tenant, &receipt)
    }
    fn finish_object_fence(
        &self,
        tenant: &TenantId,
        receipt: &FencedArtifact,
    ) -> Result<(), Error> {
        if !self.workspace.owns_fence(tenant, receipt) {
            return Err(Error::Invalid("object fence confirmation"));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let registered: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM artifacts WHERE tenant=?1 AND id=?2)",
            params![tenant.as_str(), receipt.id().as_str()],
            |r| r.get(0),
        )?;
        if registered {
            return Err(Error::Corrupt);
        }
        let changed=tx.execute("UPDATE object_fences SET state='sealed',publication_kind=NULL WHERE tenant=?1 AND id=?2 AND marker_digest=?3 AND marker_size=?4",params![tenant.as_str(),receipt.id().as_str(),receipt.marker_digest().as_str(),to_i64(receipt.marker_size())?])?;
        if changed != 1 {
            return Err(Error::Corrupt);
        }
        tx.execute(
            "DELETE FROM storage_publications WHERE kind='artifact' AND tenant=?1 AND id=?2",
            params![tenant.as_str(), receipt.id().as_str()],
        )?;
        commit_transaction(tx)?;
        Ok(())
    }
}

pub(crate) fn has_object_fence(
    connection: &impl DatabaseSession,
    tenant: &TenantId,
    id: &ArtifactId,
) -> Result<bool, Error> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM object_fences WHERE tenant=?1 AND id=?2)",
        params![tenant.as_str(), id.as_str()],
        |r| r.get(0),
    )?)
}
