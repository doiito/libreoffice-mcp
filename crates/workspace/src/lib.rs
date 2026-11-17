//! Private capability-scoped storage for the document service.
//!
//! Tenant identity must come from the authenticated service context. These types
//! prevent path interpretation; they do not authenticate a tenant. Only the
//! operator chooses the absolute workspace root. No request accepts a disk path.
#[doc(hidden)]
pub mod activity;
mod budget;
mod ids;
pub use budget::IoBudget;
mod recovery;
mod remote;
pub use recovery::{
    FENCE_RESERVE_BYTES, FencePlan, FencedArtifact, RemovedCasSource, StagedCasSource,
};
mod storage_config;
pub use storage_config::{S3Config, StorageConfig};
use zeroize::Zeroizing;

pub use ids::{ArtifactId, Digest, DocumentId, DocumentName, InboxName, TenantId};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid document storage configuration or private credentials")]
    StorageConfig,
    #[error("document storage identity does not match this workspace")]
    StorageIdentity,
    #[error("document storage request failed")]
    StorageUnavailable,
    #[error("document storage write outcome is unresolved; reservation retained")]
    StorageUncertain,
    #[error("invalid {0}")]
    InvalidId(&'static str),
    #[error("workspace root must be an absolute path without parent components")]
    InvalidRoot,
    #[error("private workspace ACL and crash durability are not yet implemented on this platform")]
    UnsupportedPlatform,
    #[error("workspace is already in use")]
    InUse,
    #[error("workspace entry must be private, service-owned and of the expected file type")]
    Permissions,
    #[error("object exceeds byte budget")]
    TooLarge,
    #[error("stored object digest mismatch")]
    Integrity,
    #[error("workspace I/O failure")]
    Io(#[from] io::Error),
}

/// Read an operator-owned secret without following any symbolic link.
///
/// This is the common boundary for credentials consumed by storage and other
/// process-level integrations.  The path is never request-derived; callers
/// must provide an absolute operator configuration path.  On Unix the final
/// entry must be a non-empty, single-link, service-owned regular file with no
/// group/other permissions.  A bounded, zeroizing buffer prevents both FIFO
/// blocking and unbounded secret ingestion.
pub fn read_private_file(path: &Path, max_bytes: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
    read_operator_file(path, max_bytes, true)
}

/// Read an operator-owned public certificate or trust file. Group/world read
/// bits are allowed, but no non-owner write bit is accepted.
pub fn read_readonly_file(path: &Path, max_bytes: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
    read_operator_file(path, max_bytes, false)
}

fn read_operator_file(
    path: &Path,
    max_bytes: usize,
    private: bool,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    if !cfg!(unix) {
        return Err(Error::UnsupportedPlatform);
    }
    if max_bytes == 0 || !path.is_absolute() {
        return Err(Error::StorageConfig);
    }
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return Err(Error::StorageConfig);
    }
    let mut names = Vec::new();
    for component in components {
        if let Component::Normal(name) = component {
            names.push(name);
        } else {
            return Err(Error::StorageConfig);
        }
    }
    let (file_name, parents) = names.split_last().ok_or(Error::StorageConfig)?;
    let mut directory = Dir::open_ambient_dir("/", cap_std::ambient_authority())?;
    for parent in parents {
        directory = directory.open_dir_nofollow(parent)?;
    }
    let mut open = options();
    open.read(true);
    let file = directory.open_with(file_name, &open)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::Permissions);
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if metadata.uid() != 0 && metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & if private { 0o077 } else { 0o022 } != 0
        {
            return Err(Error::Permissions);
        }
    }
    check_single_link(&metadata)?;
    if metadata.len() == 0 || metadata.len() > max_bytes as u64 {
        return Err(Error::StorageConfig);
    }
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Zeroizing::new(Vec::with_capacity(
        usize::try_from(metadata.len())
            .unwrap_or(max_bytes)
            .min(max_bytes),
    ));
    file.take(limit).read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() > max_bytes {
        return Err(Error::StorageConfig);
    }
    Ok(bytes)
}

/// Holding this value holds the exclusive process lock. Share it with `Arc`;
/// never delete or replace `service.lock` during the lifetime of a service.
pub struct Workspace {
    root: Dir,
    path: PathBuf,
    lock: Arc<std::fs::File>,
    instance: ulid::Ulid,
    storage: StorageConfig,
    remote: Option<Arc<remote::Remote>>,
    import_gate: std::sync::Mutex<()>,
    metadata_initialization_gate: std::sync::Mutex<()>,
    io_cancel: Arc<budget::Signal>,
}

impl Workspace {
    /// Creates only the final root component; its ancestors must already exist.
    /// All components are opened without following symlinks.
    pub fn open(path: &Path) -> Result<Self, Error> {
        Self::open_with_storage(path, &StorageConfig::Local {})
    }
    pub fn open_with_storage(path: &Path, storage: &StorageConfig) -> Result<Self, Error> {
        storage.validate()?;
        if !cfg!(unix) {
            return Err(Error::UnsupportedPlatform);
        }
        if !path.is_absolute() {
            return Err(Error::InvalidRoot);
        }
        let mut anchor = PathBuf::new();
        let mut names = Vec::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => anchor.push(component.as_os_str()),
                Component::Normal(name) => names.push(name.to_owned()),
                _ => return Err(Error::InvalidRoot),
            }
        }
        if names.is_empty() {
            return Err(Error::InvalidRoot);
        }
        let mut root = Dir::open_ambient_dir(anchor, cap_std::ambient_authority())?;
        for (index, name) in names.iter().enumerate() {
            root = if index + 1 == names.len() {
                private_dir(&root, name.as_ref())?
            } else {
                root.open_dir_nofollow(name)?
            };
        }
        check_dir(&root)?;
        let mut options = options();
        options.read(true).write(true).create(true);
        let lock = root.open_with("service.lock", &options)?;
        check_file(&lock.metadata()?)?;
        check_single_link(&lock.metadata()?)?;
        let lock = lock.into_std();
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => Error::InUse,
            std::fs::TryLockError::Error(error) => Error::Io(error),
        })?;
        let state = private_dir(&root, Path::new("state"))?;
        // Create the DB before SQLite sees it, with private permissions and no
        // symlink following. SQLite then opens this fixed operator-owned path.
        let file = state.open_with("jobs.db", &options)?;
        check_file(&file.metadata()?)?;
        check_single_link(&file.metadata()?)?;
        file.sync_all()?;
        sync_dir(&state)?;
        private_dir(&root, Path::new("tenants"))?;
        sync_dir(&root)?;
        let io_cancel = Arc::new(budget::Signal::default());
        Ok(Self {
            root,
            path: path.to_owned(),
            lock: Arc::new(lock),
            instance: ulid::Ulid::generate(),
            storage: storage.clone(),
            remote: match storage {
                StorageConfig::Local {} => None,
                StorageConfig::S3(config) => {
                    Some(Arc::new(remote::Remote::new(config, io_cancel.clone())?))
                }
            },
            import_gate: std::sync::Mutex::new(()),
            metadata_initialization_gate: std::sync::Mutex::new(()),
            io_cancel,
        })
    }

    /// Operator-only fixed DB path. It must never be derived from tool arguments.
    pub fn database_path(&self) -> PathBuf {
        self.path.join("state/jobs.db")
    }

    /// Process instance identity protected by this workspace's OS lock.
    pub fn instance_id(&self) -> String {
        self.instance.to_string()
    }

    pub fn tenant(&self, tenant: &TenantId) -> Result<TenantWorkspace, Error> {
        let tenants = self.root.open_dir_nofollow("tenants")?;
        check_dir(&tenants)?;
        let root = private_dir(&tenants, Path::new(tenant.as_str()))?;
        Ok(TenantWorkspace {
            _lock: self.lock.clone(),
            tenant: tenant.clone(),
            instance: self.instance,
            remote: self.remote.clone(),
            io_budget: None,
            inbox: private_dir(&root, Path::new("inbox"))?,
            cas: private_dir(&root, Path::new("cas"))?,
            cache: private_dir(&root, Path::new("cache"))?,
            staging: private_dir(&root, Path::new("staging"))?,
            outputs: private_dir(&root, Path::new("outputs"))?,
            imports: private_dir(&root, Path::new("imports"))?,
        })
    }

    pub fn owns_publication(&self, tenant: &TenantId, receipt: &PublishedArtifact) -> bool {
        self.instance == receipt.instance && tenant == &receipt.tenant
    }
    pub fn owns_plan(&self, tenant: &TenantId, plan: &ArtifactPlan) -> bool {
        self.owns_publication(tenant, &plan.0)
    }
    pub fn owns_deletion(&self, tenant: &TenantId, receipt: &DeletedArtifact) -> bool {
        self.instance == receipt.instance && tenant == &receipt.tenant
    }
    pub fn storage_config(&self) -> &StorageConfig {
        &self.storage
    }
    pub fn lock_imports(&self) -> Result<std::sync::MutexGuard<'_, ()>, Error> {
        self.lock_imports_with_budget(&IoBudget::new(std::time::Duration::from_secs(60)))
    }
    pub fn lock_imports_with_budget(
        &self,
        budget: &IoBudget,
    ) -> Result<std::sync::MutexGuard<'_, ()>, Error> {
        self.lock_gate_with_budget(&self.import_gate, budget)
    }
    /// Serialize connection initialization/migration under this Workspace's
    /// process lock. Ordinary metadata operations do not acquire this gate.
    /// Callers must acquire it before opening SQLite and never while holding
    /// an import gate or a metadata connection. The original deadline applies.
    pub fn lock_metadata_initialization_with_budget(
        &self,
        budget: &IoBudget,
    ) -> Result<std::sync::MutexGuard<'_, ()>, Error> {
        self.lock_gate_with_budget(&self.metadata_initialization_gate, budget)
    }
    fn lock_gate_with_budget<'a>(
        &self,
        gate: &'a std::sync::Mutex<()>,
        budget: &IoBudget,
    ) -> Result<std::sync::MutexGuard<'a, ()>, Error> {
        loop {
            self.check_io(budget)?;
            match gate.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(std::sync::TryLockError::Poisoned(_)) => return Err(Error::StorageUnavailable),
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(budget.remaining()?.min(std::time::Duration::from_millis(5)))
                }
            }
        }
    }
    pub fn tenant_with_budget(
        &self,
        tenant: &TenantId,
        budget: &IoBudget,
    ) -> Result<TenantWorkspace, Error> {
        self.check_io(budget)?;
        let mut view = self.tenant(tenant)?;
        view.io_budget = Some(budget.clone());
        Ok(view)
    }
    pub fn check_io(&self, budget: &IoBudget) -> Result<(), Error> {
        budget.check()?;
        if self.io_cancel.is_cancelled() {
            return Err(Error::StorageUnavailable);
        }
        Ok(())
    }
    /// Permanently stop this workspace's remote IO, including queued callers.
    pub fn cancel_io(&self) {
        self.io_cancel.cancel();
    }
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }
    pub fn claim_storage(
        &self,
        deployment: &str,
        fingerprint: &Digest,
        initializing: bool,
    ) -> Result<(), Error> {
        self.claim_storage_with_budget(
            deployment,
            fingerprint,
            initializing,
            &IoBudget::new(std::time::Duration::from_secs(60)),
        )
    }
    pub fn claim_storage_with_budget(
        &self,
        deployment: &str,
        fingerprint: &Digest,
        initializing: bool,
        budget: &IoBudget,
    ) -> Result<(), Error> {
        self.check_io(budget)?;
        if let Some(remote) = &self.remote {
            remote.claim(deployment, fingerprint, initializing, Some(budget))?;
        }
        Ok(())
    }

    /// Internal execution scratch. Only the launcher receives the host path;
    /// tools accept bytes/IDs and never expose it in an MCP response.
    pub fn create_task_directory(&self, tenant: &TenantId) -> Result<TaskDirectory, Error> {
        let workspace = self.tenant(tenant)?;
        let name = format!("task_{}", ulid::Ulid::generate());
        let dir = private_dir(&workspace.staging, Path::new(&name))?;
        Ok(TaskDirectory {
            dir: Some(dir),
            path: self
                .path
                .join("tenants")
                .join(tenant.as_str())
                .join("staging")
                .join(name),
            _lock: self.lock.clone(),
        })
    }
}

pub struct TaskDirectory {
    dir: Option<Dir>,
    path: PathBuf,
    _lock: Arc<std::fs::File>,
}
impl TaskDirectory {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn dir(&self) -> &Dir {
        self.dir
            .as_ref()
            .expect("task directory remains open until close")
    }
    /// Return a cleanup failure to the supervisor before it reports success.
    pub fn close(mut self) -> Result<(), Error> {
        if let Some(dir) = self.dir.take() {
            dir.remove_open_dir_all()?;
        }
        Ok(())
    }
}
impl Drop for TaskDirectory {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = dir.remove_open_dir_all();
        }
    }
}

pub struct TenantWorkspace {
    _lock: Arc<std::fs::File>,
    tenant: TenantId,
    instance: ulid::Ulid,
    remote: Option<Arc<remote::Remote>>,
    io_budget: Option<IoBudget>,
    inbox: Dir,
    cas: Dir,
    cache: Dir,
    staging: Dir,
    outputs: Dir,
    imports: Dir,
}

/// A receipt created only after durable no-clobber publication. Callers should
/// register it in the job transaction before exposing it to a client.
#[derive(Debug, Clone)]
pub struct PublishedArtifact {
    tenant: TenantId,
    instance: ulid::Ulid,
    id: ArtifactId,
    digest: Digest,
    size: u64,
}

/// An immutable output identity allocated before I/O, for the durable quota
/// journal. Only workspace code can bind its tenant, instance and content.
pub struct ArtifactPlan(PublishedArtifact);
impl ArtifactPlan {
    pub fn id(&self) -> &ArtifactId {
        self.0.id()
    }
    pub fn digest(&self) -> &Digest {
        self.0.digest()
    }
    pub fn size(&self) -> u64 {
        self.0.size()
    }
}
pub struct DeletedArtifact {
    tenant: TenantId,
    instance: ulid::Ulid,
    id: ArtifactId,
}
impl DeletedArtifact {
    pub fn id(&self) -> &ArtifactId {
        &self.id
    }
}

impl PublishedArtifact {
    pub fn id(&self) -> &ArtifactId {
        &self.id
    }
    pub fn digest(&self) -> &Digest {
        &self.digest
    }
    pub fn size(&self) -> u64 {
        self.size
    }
}

impl TenantWorkspace {
    fn object_key(&self, category: &str, id: &str) -> String {
        format!("tenants/{}/{category}/{id}", self.tenant.as_str())
    }
    pub fn read_inbox(&self, name: &InboxName, max_bytes: usize) -> Result<Vec<u8>, Error> {
        read_bounded(&self.inbox, name.as_str(), max_bytes, true)
    }

    pub fn put_cas(&self, bytes: &[u8], max_bytes: usize) -> Result<Digest, Error> {
        bounded(bytes, max_bytes)?;
        let digest = Digest::of(bytes);
        if let Some(remote) = &self.remote {
            remote.put(
                &self.object_key("cas", digest.as_str()),
                bytes,
                self.io_budget.as_ref(),
            )?;
            return Ok(digest);
        }
        if let Err(error) = self.publish(&self.cas, digest.as_str(), bytes) {
            if !matches!(&error, Error::Io(e) if e.kind() == io::ErrorKind::AlreadyExists) {
                return Err(error);
            }
            // Deduplication never trusts an existing name alone.
            if self.read_cas(&digest, max_bytes)? != bytes {
                return Err(Error::Integrity);
            }
        }
        Ok(digest)
    }

    pub fn read_cas(&self, digest: &Digest, max_bytes: usize) -> Result<Vec<u8>, Error> {
        let bytes = if let Some(remote) = &self.remote {
            remote.read(
                &self.object_key("cas", digest.as_str()),
                max_bytes,
                self.io_budget.as_ref(),
            )?
        } else {
            read_bounded(&self.cas, digest.as_str(), max_bytes, false)?
        };
        verify(&bytes, digest)?;
        Ok(bytes)
    }

    pub fn publish_artifact(
        &self,
        bytes: &[u8],
        max_bytes: usize,
    ) -> Result<PublishedArtifact, Error> {
        let plan = self.plan_artifact(bytes, max_bytes)?;
        self.publish_planned(&plan, bytes, max_bytes)
    }
    pub fn plan_artifact(&self, bytes: &[u8], max_bytes: usize) -> Result<ArtifactPlan, Error> {
        bounded(bytes, max_bytes)?;
        Ok(ArtifactPlan(PublishedArtifact {
            tenant: self.tenant.clone(),
            instance: self.instance,
            id: ArtifactId::generate(),
            digest: Digest::of(bytes),
            size: bytes.len() as u64,
        }))
    }
    pub fn publish_planned(
        &self,
        plan: &ArtifactPlan,
        bytes: &[u8],
        max_bytes: usize,
    ) -> Result<PublishedArtifact, Error> {
        bounded(bytes, max_bytes)?;
        if plan.0.tenant != self.tenant
            || plan.0.instance != self.instance
            || plan.size() != bytes.len() as u64
            || plan.digest() != &Digest::of(bytes)
        {
            return Err(Error::Integrity);
        }
        if let Some(remote) = &self.remote {
            remote.put(
                &self.object_key("outputs", plan.id().as_str()),
                bytes,
                self.io_budget.as_ref(),
            )?;
        } else {
            self.publish(&self.outputs, plan.id().as_str(), bytes)?;
        }
        Ok(plan.0.clone())
    }

    /// Authorization and job/result expiry must be checked by the store first.
    pub fn read_artifact(
        &self,
        id: &ArtifactId,
        digest: &Digest,
        max_bytes: usize,
    ) -> Result<Vec<u8>, Error> {
        let bytes = if let Some(remote) = &self.remote {
            remote.read(
                &self.object_key("outputs", id.as_str()),
                max_bytes,
                self.io_budget.as_ref(),
            )?
        } else {
            read_bounded(&self.outputs, id.as_str(), max_bytes, false)?
        };
        verify(&bytes, digest)?;
        Ok(bytes)
    }

    /// Bounded transport range from a private, durably published artifact. The
    /// store must authorize the ID and supply its recorded total size first.
    /// Clients verify the complete object against the recorded whole SHA-256;
    /// the transport also supplies a hash per chunk. This avoids O(n²) reads
    /// when exporting a large artifact in small MCP resource pages.
    pub fn read_artifact_chunk(
        &self,
        id: &ArtifactId,
        total_size: u64,
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>, Error> {
        if !(1..=64 * 1024).contains(&length) || offset >= total_size {
            return Err(Error::TooLarge);
        }
        if let Some(remote) = &self.remote {
            return remote.range(
                &self.object_key("outputs", id.as_str()),
                total_size,
                offset,
                length,
                self.io_budget.as_ref(),
            );
        }
        let mut open = options();
        open.read(true);
        let mut file = self.outputs.open_with(id.as_str(), &open)?;
        let metadata = file.metadata()?;
        check_file(&metadata)?;
        check_single_link(&metadata)?;
        if metadata.len() != total_size {
            return Err(Error::Integrity);
        }
        let length = (total_size - offset).min(length as u64) as usize;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    /// Intended for a failed publication transaction or a store cleanup outbox.
    pub fn remove_artifact(&self, id: &ArtifactId) -> Result<(), Error> {
        self.delete_artifact(id).map(|_| ())
    }
    pub fn delete_artifact(&self, id: &ArtifactId) -> Result<DeletedArtifact, Error> {
        if let Some(remote) = &self.remote {
            remote.delete(
                &self.object_key("outputs", id.as_str()),
                self.io_budget.as_ref(),
            )?;
        } else {
            remove_if_exists(&self.outputs, id.as_str())?;
            sync_dir(&self.outputs)?;
        }
        Ok(DeletedArtifact {
            tenant: self.tenant.clone(),
            instance: self.instance,
            id: id.clone(),
        })
    }

    /// Cache contents are untrusted derived data. The runtime must decode and
    /// validate its versioned envelope, and still validate input when filling.
    pub fn put_cache(&self, key: &Digest, bytes: &[u8], max_bytes: usize) -> Result<(), Error> {
        bounded(bytes, max_bytes)?;
        self.publish(&self.cache, key.as_str(), bytes)
    }

    pub fn read_cache(&self, key: &Digest, max_bytes: usize) -> Result<Vec<u8>, Error> {
        read_bounded(&self.cache, key.as_str(), max_bytes, false)
    }

    pub fn remove_cache(&self, key: &Digest) -> Result<(), Error> {
        remove_if_exists(&self.cache, key.as_str())
    }

    fn publish(&self, target: &Dir, name: &str, bytes: &[u8]) -> Result<(), Error> {
        let _activity = activity::PhaseScope::enter(activity::IoPhase::LocalWrite);
        let temporary = format!("stage_{}", ulid::Ulid::generate());
        let mut options = options();
        options.write(true).create_new(true);
        let mut file = self.staging.open_with(&temporary, &options)?;
        let result = (|| {
            file.write_all(bytes)?;
            {
                let _sync = activity::PhaseScope::enter(activity::IoPhase::LocalSync);
                file.sync_all()?;
            }
            // A hard link is atomic, cannot replace an existing destination,
            // and remains inside capabilities on the same workspace volume.
            self.staging.hard_link(&temporary, target, name)?;
            sync_dir(target)?;
            Ok::<_, Error>(())
        })();
        drop(file);
        let cleanup = remove_if_exists(&self.staging, &temporary);
        result.and(cleanup)
    }
}

fn bounded(bytes: &[u8], max_bytes: usize) -> Result<(), Error> {
    if bytes.len() > max_bytes {
        Err(Error::TooLarge)
    } else {
        Ok(())
    }
}

fn verify(bytes: &[u8], expected: &Digest) -> Result<(), Error> {
    if &Digest::of(bytes) == expected {
        Ok(())
    } else {
        Err(Error::Integrity)
    }
}

fn read_bounded(
    dir: &Dir,
    name: &str,
    max_bytes: usize,
    single_link: bool,
) -> Result<Vec<u8>, Error> {
    let _activity = activity::PhaseScope::enter(activity::IoPhase::LocalRead);
    let mut options = options();
    options.read(true);
    let file = dir.open_with(name, &options)?;
    let metadata = file.metadata()?;
    check_file(&metadata)?;
    if single_link {
        check_single_link(&metadata)?;
    }
    if metadata.len() > max_bytes as u64 {
        return Err(Error::TooLarge);
    }
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::with_capacity((metadata.len() as usize).min(max_bytes));
    file.take(limit).read_to_end(&mut bytes)?;
    bounded(&bytes, max_bytes)?;
    Ok(bytes)
}

fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        // Opening a hostile FIFO must not block before the file type check.
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    options
}

fn private_dir(parent: &Dir, name: &Path) -> Result<Dir, Error> {
    #[cfg(unix)]
    let mut builder = DirBuilder::new();
    #[cfg(not(unix))]
    let builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match parent.create_dir_with(name, &builder) {
        Ok(()) => sync_dir(parent)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error.into()),
    }
    let dir = parent.open_dir_nofollow(name)?;
    check_dir(&dir)?;
    Ok(dir)
}

fn check_dir(dir: &Dir) -> Result<(), Error> {
    let metadata = dir.dir_metadata()?;
    if !metadata.is_dir() {
        return Err(Error::Permissions);
    }
    check_private(&metadata)
}

fn check_file(metadata: &Metadata) -> Result<(), Error> {
    if !metadata.is_file() {
        return Err(Error::Permissions);
    }
    check_private(metadata)
}

fn check_single_link(metadata: &Metadata) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(Error::Permissions);
        }
    }
    #[cfg(not(unix))]
    let _ = metadata;
    Ok(())
}

fn check_private(metadata: &Metadata) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o077 != 0 {
            return Err(Error::Permissions);
        }
    }
    #[cfg(not(unix))]
    let _ = metadata; // ACL verification is a separate deployment gate.
    Ok(())
}

fn sync_dir(dir: &Dir) -> Result<(), Error> {
    let _activity = activity::PhaseScope::enter(activity::IoPhase::LocalSync);
    // Windows directory FlushFileBuffers needs a platform-specific handle/ACL
    // implementation. Do not claim crash durability there from Linux tests.
    #[cfg(unix)]
    // cap-std may hold O_PATH directory descriptors on Linux; fsync on that
    // descriptor returns EBADF. Reopen '.' for reading through the capability.
    dir.open_with(".", OpenOptions::new().read(true))?
        .sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn remove_if_exists(dir: &Dir, name: &str) -> Result<(), Error> {
    match dir.remove_file(name) {
        Ok(()) => sync_dir(dir),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(all(test, not(unix)))]
mod platform_tests {
    #[test]
    fn private_workspace_fails_closed_without_acl_and_durability_support() {
        assert!(matches!(
            super::Workspace::open(std::path::Path::new("C:\\workspace")),
            Err(super::Error::UnsupportedPlatform)
        ));
    }
}
