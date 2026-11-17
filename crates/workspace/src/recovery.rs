use super::*;

/// Reserved before any S3 output PUT, including empty extraction snapshots.
pub const FENCE_RESERVE_BYTES: u64 = 256;

pub struct FencePlan {
    tenant: TenantId,
    instance: ulid::Ulid,
    id: ArtifactId,
    original_digest: Digest,
    original_size: u64,
    marker: Vec<u8>,
}
impl FencePlan {
    pub fn id(&self) -> &ArtifactId {
        &self.id
    }
    pub fn original_digest(&self) -> &Digest {
        &self.original_digest
    }
    pub fn original_size(&self) -> u64 {
        self.original_size
    }
    pub fn marker_digest(&self) -> Digest {
        Digest::of(&self.marker)
    }
    pub fn marker_size(&self) -> u64 {
        self.marker.len() as u64
    }
}
pub struct FencedArtifact {
    plan: FencePlan,
}
impl FencedArtifact {
    pub fn id(&self) -> &ArtifactId {
        self.plan.id()
    }
    pub fn marker_digest(&self) -> Digest {
        self.plan.marker_digest()
    }
    pub fn marker_size(&self) -> u64 {
        self.plan.marker_size()
    }
}
pub struct StagedCasSource {
    tenant: TenantId,
    instance: ulid::Ulid,
    digest: Digest,
    size: u64,
}
impl StagedCasSource {
    pub fn digest(&self) -> &Digest {
        &self.digest
    }
    pub fn size(&self) -> u64 {
        self.size
    }
}
pub struct RemovedCasSource {
    tenant: TenantId,
    instance: ulid::Ulid,
    digest: Digest,
}
impl RemovedCasSource {
    pub fn digest(&self) -> &Digest {
        &self.digest
    }
}

impl Workspace {
    pub fn plan_fence(
        &self,
        tenant: &TenantId,
        id: &ArtifactId,
        digest: &Digest,
        size: u64,
        deployment: &str,
    ) -> Result<FencePlan, Error> {
        let deployment_id =
            ulid::Ulid::from_string(deployment).map_err(|_| Error::StorageIdentity)?;
        if deployment_id.to_string() != deployment || size > 512 * 1024 * 1024 {
            return Err(Error::StorageIdentity);
        }
        let marker =
            format!("LOMCP_OBJECT_FENCE/v1\n{deployment}\n{tenant}\n{id}\n{digest}\n").into_bytes();
        if marker.len() as u64 > FENCE_RESERVE_BYTES {
            return Err(Error::TooLarge);
        }
        Ok(FencePlan {
            tenant: tenant.clone(),
            instance: self.instance,
            id: id.clone(),
            original_digest: digest.clone(),
            original_size: size,
            marker,
        })
    }
    pub fn owns_fence_plan(&self, tenant: &TenantId, plan: &FencePlan) -> bool {
        self.instance == plan.instance && tenant == &plan.tenant
    }
    pub fn owns_fence(&self, tenant: &TenantId, receipt: &FencedArtifact) -> bool {
        self.owns_fence_plan(tenant, &receipt.plan)
    }
    pub fn owns_cas_source(&self, tenant: &TenantId, receipt: &StagedCasSource) -> bool {
        self.instance == receipt.instance && tenant == &receipt.tenant
    }
    pub fn owns_cas_source_removal(&self, tenant: &TenantId, receipt: &RemovedCasSource) -> bool {
        self.instance == receipt.instance && tenant == &receipt.tenant
    }
}
impl TenantWorkspace {
    pub fn install_fence(&self, plan: FencePlan) -> Result<FencedArtifact, Error> {
        if plan.instance != self.instance || plan.tenant != self.tenant {
            return Err(Error::StorageIdentity);
        }
        let remote = self.remote.as_ref().ok_or(Error::StorageConfig)?;
        remote.install_fence(
            &self.object_key("outputs", plan.id.as_str()),
            &plan.marker,
            &plan.original_digest,
            plan.original_size,
            self.io_budget.as_ref(),
        )?;
        Ok(FencedArtifact { plan })
    }
    /// Journal reservation must precede this write. A partial file is named
    /// by the registered digest, so a crash never leaves an unowned random file.
    pub fn stage_cas_source(
        &self,
        bytes: &[u8],
        max_bytes: usize,
    ) -> Result<StagedCasSource, Error> {
        bounded(bytes, max_bytes)?;
        let digest = Digest::of(bytes);
        let mut open = options();
        open.write(true).create_new(true);
        match self.imports.open_with(digest.as_str(), &open) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.sync_all()?;
                sync_dir(&self.imports)?;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if self.read_cas_source(&digest, max_bytes)? != bytes {
                    return Err(Error::Integrity);
                }
                let mut read = options();
                read.read(true);
                self.imports.open_with(digest.as_str(), &read)?.sync_all()?;
                sync_dir(&self.imports)?;
            }
            Err(error) => return Err(error.into()),
        }
        Ok(StagedCasSource {
            tenant: self.tenant.clone(),
            instance: self.instance,
            digest,
            size: bytes.len() as u64,
        })
    }
    pub fn read_cas_source(&self, digest: &Digest, max_bytes: usize) -> Result<Vec<u8>, Error> {
        let bytes = read_bounded(&self.imports, digest.as_str(), max_bytes, true)?;
        verify(&bytes, digest)?;
        Ok(bytes)
    }
    pub fn remove_cas_source(&self, digest: &Digest) -> Result<RemovedCasSource, Error> {
        remove_if_exists(&self.imports, digest.as_str())?;
        sync_dir(&self.imports)?;
        Ok(RemovedCasSource {
            tenant: self.tenant.clone(),
            instance: self.instance,
            digest: digest.clone(),
        })
    }
}
