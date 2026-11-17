//! Self-contained Linux installer. The executable's appended payload is a
//! bounded manifest followed by regular files, never a shell or tar archive.
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, Metadata, OpenOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MAGIC: &[u8; 16] = b"LOMCP_BUNDLE_V1!";
const MAX_BUNDLE: u64 = 512 * 1024 * 1024;
const MAX_PREFLIGHT_OUTPUT: usize = 64 * 1024;
const VERSION_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
const DATABASE_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(75);

fn need(condition: bool, message: &str) -> Result<()> {
    if !condition {
        return Err(message.into());
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    size: u64,
    sha256: String,
    mode: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    kind: String,
    release: String,
    architecture: String,
    version: String,
    state_format: u32,
    #[serde(default)]
    metadata_schema_version: Option<u32>,
    production_release: bool,
    files: Vec<Entry>,
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

fn validate(manifest: &Manifest) -> Result<u64> {
    need(
        manifest.schema_version == 1
            && manifest.state_format == 1
            && manifest
                .metadata_schema_version
                .is_none_or(|version| (1..=1000).contains(&version))
            && manifest.kind == "lomcp-application"
            && safe_name(&manifest.release)
            && safe_name(&manifest.version)
            && matches!(manifest.architecture.as_str(), "x86_64" | "aarch64")
            && !manifest.files.is_empty()
            && manifest.files.len() <= 2048,
        "unsupported bundle metadata",
    )?;
    let mut names = BTreeSet::new();
    let mut total = 0_u64;
    for entry in &manifest.files {
        need(
            entry.path.len() <= 240
                && entry.path.split('/').count() <= 12
                && entry.path.split('/').all(safe_name)
                && entry.path != "bundle.json"
                && matches!(entry.mode, 0o600 | 0o700)
                && entry.sha256.len() == 64
                && entry
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && names.insert(entry.path.clone()),
            "invalid or duplicate bundle entry",
        )?;
        total = total
            .checked_add(entry.size)
            .ok_or("bundle size overflow")?;
        need(total <= MAX_BUNDLE, "bundle exceeds size limit")?;
    }
    need(names.contains("bin/lomcp"), "application binary missing")?;
    Ok(total)
}

struct Bundle {
    file: std::fs::File,
    manifest: Manifest,
    raw: Vec<u8>,
    data_offset: u64,
}
impl Bundle {
    fn open() -> Result<Self> {
        let mut file = std::fs::File::open(std::env::current_exe()?)?;
        let size = file.metadata()?.len();
        need((64..=MAX_BUNDLE).contains(&size), "invalid bundle size")?;
        file.seek(SeekFrom::End(-64))?;
        let mut footer = [0; 64];
        file.read_exact(&mut footer)?;
        need(&footer[..16] == MAGIC, "bundle payload missing")?;
        let offset = u64::from_le_bytes(footer[16..24].try_into()?);
        let length = u64::from_le_bytes(footer[24..32].try_into()?);
        need(
            offset >= 64 && (1..=4 * 1024 * 1024).contains(&length),
            "invalid manifest bounds",
        )?;
        let data_offset = offset.checked_add(length).ok_or("offset overflow")?;
        need(data_offset <= size - 64, "truncated manifest")?;
        file.seek(SeekFrom::Start(offset))?;
        let mut raw = vec![0; length as usize];
        file.read_exact(&mut raw)?;
        need(
            Sha256::digest(&raw)[..] == footer[32..],
            "manifest digest mismatch",
        )?;
        let manifest: Manifest = serde_json::from_slice(&raw)?;
        let total = validate(&manifest)?;
        need(data_offset + total == size - 64, "payload length mismatch")?;
        Ok(Self {
            file,
            manifest,
            raw,
            data_offset,
        })
    }

    fn verify(&mut self) -> Result<()> {
        self.file.seek(SeekFrom::Start(self.data_offset))?;
        for entry in &self.manifest.files {
            copy_checked(&mut self.file, &mut std::io::sink(), entry)?;
        }
        Ok(())
    }
}

fn copy_checked(input: &mut impl Read, output: &mut impl Write, entry: &Entry) -> Result<()> {
    let mut hash = Sha256::new();
    let mut remaining = entry.size;
    let mut buffer = [0_u8; 64 * 1024];
    while remaining != 0 {
        let count = buffer.len().min(remaining as usize);
        input.read_exact(&mut buffer[..count])?;
        hash.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
        remaining -= count as u64;
    }
    need(
        format!("{:x}", hash.finalize()) == entry.sha256,
        "payload digest mismatch",
    )
}

fn options() -> OpenOptions {
    use cap_std::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.follow(FollowSymlinks::No).mode(0o600);
    // A malicious FIFO must not hang an operator's installer.
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    options
}

fn metadata(meta: &Metadata, directory: bool) -> Result<()> {
    use cap_std::fs::MetadataExt;
    need(
        meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & 0o777 == if directory { 0o700 } else { 0o600 }
            && if directory {
                meta.is_dir()
            } else {
                meta.is_file() && meta.nlink() == 1
            },
        "installation entry is not private and owned by the current user",
    )
}

fn sync(dir: &Dir) -> Result<()> {
    dir.open(".")?.sync_all()?;
    Ok(())
}

fn subdir(dir: &Dir, name: &str) -> Result<Dir> {
    use cap_std::fs::DirBuilderExt;
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    match dir.create_dir_with(name, &builder) {
        Ok(()) => sync(dir)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error.into()),
    }
    let result = dir.open_dir_nofollow(name)?;
    metadata(&result.dir_metadata()?, true)?;
    Ok(result)
}

fn absolute(path: &Path, create: bool) -> Result<Dir> {
    need(
        path.is_absolute() && path != Path::new("/"),
        "an absolute installation path is required",
    )?;
    // Also bounds and quotes operator paths used in the generated POSIX launcher.
    need(
        path.as_os_str()
            .as_encoded_bytes()
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(b)),
        "path contains unsupported characters",
    )?;
    let names = path
        .components()
        .filter(|c| !matches!(c, Component::RootDir))
        .collect::<Vec<_>>();
    need(
        names.iter().all(|c| matches!(c, Component::Normal(_))),
        "parent path components forbidden",
    )?;
    let mut dir = Dir::open_ambient_dir("/", cap_std::ambient_authority())?;
    for (index, name) in names.iter().enumerate() {
        dir = if create && index == names.len() - 1 {
            subdir(&dir, name.as_os_str().to_str().ok_or("non-UTF8 path")?)?
        } else {
            dir.open_dir_nofollow(name.as_os_str())?
        };
    }
    metadata(&dir.dir_metadata()?, true)?;
    Ok(dir)
}

fn write_new(dir: &Dir, name: &str, data: &[u8], mode: u32) -> Result<()> {
    let mut opts = options();
    opts.write(true).create_new(true);
    let mut file = dir.open_with(name, &opts)?;
    file.write_all(data)?;
    file.sync_all()?;
    set_mode(&file, mode)?;
    file.sync_all()?;
    sync(dir)
}

fn set_mode(file: &cap_std::fs::File, mode: u32) -> Result<()> {
    use cap_std::fs::PermissionsExt;
    file.set_permissions(cap_std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn read_private(dir: &Dir, name: &str) -> Result<Vec<u8>> {
    let mut opts = options();
    opts.read(true);
    let mut file = dir.open_with(name, &opts)?;
    metadata(&file.metadata()?, false)?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    need(
        bytes.len() <= 4 * 1024 * 1024,
        "installed metadata too large",
    )?;
    Ok(bytes)
}

fn replace(dir: &Dir, name: &str, bytes: &[u8]) -> Result<()> {
    // The root lock serializes writers. A stale temporary is safe to unlink
    // without following it after a crash; never replace the lock itself.
    let temporary = format!(".{name}.pending");
    match dir.remove_file(&temporary) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    write_new(dir, &temporary, bytes, 0o600)?;
    dir.rename(&temporary, dir, name)?;
    sync(dir)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Installation {
    schema_version: u32,
    state: PathBuf,
    #[serde(default)]
    metadata_schema_version: Option<u32>,
}

fn installation(dir: &Dir) -> Result<Option<Installation>> {
    match read_private(dir, "installation.json") {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateSchema {
    schema_version: u32,
    metadata_schema_version: u32,
}

fn ensure_state_schema(dir: &Dir, expected: u32, first_install: bool) -> Result<()> {
    match read_private(dir, "schema-lock.json") {
        Ok(bytes) => {
            let lock: StateSchema = serde_json::from_slice(&bytes)?;
            need(
                lock.schema_version == 1 && lock.metadata_schema_version == expected,
                "state directory schema differs from candidate; restore is required",
            )
        }
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            need(first_install, "state schema lock is missing")?;
            need(
                dir.entries()?.next().transpose()?.is_none(),
                "existing state directory lacks a schema lock",
            )?;
            write_new(
                dir,
                "schema-lock.json",
                &serde_json::to_vec(&StateSchema {
                    schema_version: 1,
                    metadata_schema_version: expected,
                })?,
                0o600,
            )
        }
        Err(e) => Err(e),
    }
}

fn verify_installed_state(dir: &Dir, expected: Option<u32>) -> Result<u32> {
    let record = installation(dir)?.ok_or("installation record is missing")?;
    need(
        record.schema_version == 1,
        "unsupported installation record",
    )?;
    let version = record
        .metadata_schema_version
        .ok_or("installed metadata schema is unknown")?;
    need(
        (1..=1000).contains(&version),
        "invalid installed metadata schema",
    )?;
    if let Some(expected) = expected {
        need(
            version == expected,
            "installed metadata schema differs from active release",
        )?;
    }
    let state_dir = absolute(&record.state, false)?;
    ensure_state_schema(&state_dir, version, false)?;
    read_private(&state_dir, "config.toml")?;
    let data = state_dir.open_dir_nofollow("data")?;
    metadata(&data.dir_metadata()?, true)?;
    let mut opts = options();
    opts.read(true);
    let lock = data.open_with("service.lock", &opts)?;
    metadata(&lock.metadata()?, false)?;
    Ok(version)
}

/// The running service owns this same exclusive lock for its entire lifetime.
/// Keep the returned file alive until the pointer operation has finished, so
/// a new service cannot start between inspection and activation.
fn lock_workspace(data: &Dir, allow_create: bool) -> Result<std::fs::File> {
    let mut opts = options();
    opts.read(true).write(true).create(allow_create);
    let lock = data.open_with("service.lock", &opts)?;
    metadata(&lock.metadata()?, false)?;
    let lock = lock.into_std();
    lock.try_lock()
        .map_err(|_| "workspace is in use; stop the service before changing the installation")?;
    Ok(lock)
}

fn current(dir: &Dir) -> Result<Option<String>> {
    match dir.read_link("current") {
        Ok(link) => {
            let text = link.to_str().ok_or("invalid current link")?;
            let name = text
                .strip_prefix("releases/")
                .ok_or("invalid current link")?;
            need(safe_name(name), "invalid current release")?;
            Ok(Some(name.to_owned()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn history(dir: &Dir) -> Result<Vec<String>> {
    let Some(active) = current(dir)? else {
        return Ok(vec![]);
    };
    let mut rows: Vec<String> = serde_json::from_slice(&read_private(dir, "history.json")?)?;
    need(
        rows.len() <= 128 && rows.iter().all(|s| safe_name(s)),
        "invalid activation history",
    )?;
    let index = rows
        .iter()
        .position(|s| s == &active)
        .ok_or("activation history mismatch")?;
    // If power failed before the pointer switch, ignore the unactivated head.
    rows.drain(..index);
    Ok(rows)
}

fn activate(dir: &Dir, candidate: &str, mut old: Vec<String>) -> Result<()> {
    old.retain(|name| name != candidate);
    old.insert(0, candidate.to_owned());
    old.truncate(128);
    // History precedes the single atomic activation. Either pointer value is
    // recoverable from this fsynced list, including a crash between these steps.
    replace(dir, "history.json", &serde_json::to_vec(&old)?)?;
    match dir.remove_file(".current.pending") {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    dir.symlink(format!("releases/{candidate}"), ".current.pending")?;
    dir.rename(".current.pending", dir, "current")?;
    sync(dir)
}

fn verify_release(releases: &Dir, name: &str) -> Result<Manifest> {
    need(safe_name(name), "invalid release name")?;
    let dir = releases.open_dir_nofollow(name)?;
    metadata(&dir.dir_metadata()?, true)?;
    let manifest: Manifest = serde_json::from_slice(&read_private(&dir, "bundle.json")?)?;
    validate(&manifest)?;
    need(
        manifest.release == name && manifest.architecture == std::env::consts::ARCH,
        "release identity or architecture mismatch",
    )?;
    for entry in &manifest.files {
        let (parent, file) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
        let mut folder = dir.try_clone()?;
        for part in parent.split('/').filter(|p| !p.is_empty()) {
            folder = folder.open_dir_nofollow(part)?;
            metadata(&folder.dir_metadata()?, true)?;
        }
        let mut opts = options();
        opts.read(true);
        let mut source = folder.open_with(file, &opts)?;
        use cap_std::fs::MetadataExt;
        let meta = source.metadata()?;
        need(
            meta.is_file()
                && meta.nlink() == 1
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode() & 0o777 == entry.mode
                && meta.len() == entry.size,
            "installed file metadata mismatch",
        )?;
        copy_checked(&mut source, &mut std::io::sink(), entry)?;
    }
    Ok(manifest)
}

fn activation_schema(current: Option<&Manifest>, candidate: &Manifest) -> Result<()> {
    let version = candidate
        .metadata_schema_version
        .ok_or("candidate metadata schema is unknown")?;
    if let Some(current) = current {
        need(
            current.metadata_schema_version == Some(version),
            "metadata schema differs or is unknown; restore is required before activation",
        )?;
    }
    Ok(())
}

fn stop_candidate(child: &mut Child) {
    // Each candidate is its own process group. A helper retaining stdout must
    // not keep the installer waiting after the candidate leader exits.
    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn bounded_candidate_output(command: &mut Command, timeout: Duration) -> Result<Output> {
    command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    let mut pipe = child.stdout.take().ok_or("candidate stdout unavailable")?;
    if let Err(error) = rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK) {
        stop_candidate(&mut child);
        return Err(error.into());
    }
    let deadline = Instant::now() + timeout;
    let mut stdout = Vec::new();
    let mut eof = false;
    let mut status = None;
    loop {
        let mut buffer = [0_u8; 4096];
        match pipe.read(&mut buffer) {
            Ok(0) => eof = true,
            Ok(n) => {
                if n > MAX_PREFLIGHT_OUTPUT - stdout.len() {
                    stop_candidate(&mut child);
                    return Err("candidate preflight output limit exceeded".into());
                }
                stdout.extend_from_slice(&buffer[..n]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => (),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                stop_candidate(&mut child);
                return Err(error.into());
            }
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(found) => status = found,
                Err(error) => {
                    stop_candidate(&mut child);
                    return Err(error.into());
                }
            }
        }
        if eof && let Some(status) = status {
            return Ok(Output {
                status,
                stdout,
                stderr: Vec::new(),
            });
        }
        if Instant::now() >= deadline {
            stop_candidate(&mut child);
            return Err("candidate preflight timed out".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn preflight(prefix: &Path, name: &str, expected_schema: u32) -> Result<()> {
    let binary = prefix.join("releases").join(name).join("bin/lomcp");
    let output = bounded_candidate_output(
        Command::new(binary).arg("--version").env_clear(),
        VERSION_PREFLIGHT_TIMEOUT,
    )?;
    need(output.status.success(), "candidate application cannot run")?;
    let version: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    need(
        version["name"] == "lomcp",
        "candidate application identity mismatch",
    )?;
    need(
        version["metadata_schema_version"] == expected_schema,
        "candidate application schema differs from package declaration",
    )
}

fn inspect_database(
    prefix: &Path,
    name: &str,
    state: &Path,
    expected_schema: u32,
    require_initialized: bool,
) -> Result<serde_json::Value> {
    let output = bounded_candidate_output(
        Command::new(prefix.join("releases").join(name).join("bin/lomcp"))
            .arg("inspect-metadata-schema")
            .arg("--config")
            .arg(state.join("config.toml"))
            .env_clear(),
        DATABASE_PREFLIGHT_TIMEOUT,
    )?;
    need(
        output.status.success(),
        "candidate could not inspect the metadata database",
    )?;
    let inspection: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    need(
        inspection["name"] == "lomcp"
            && inspection["metadata_schema_version"] == expected_schema
            && matches!(
                inspection["database_backend"].as_str(),
                Some("sqlite" | "postgresql" | "mariadb")
            ),
        "database inspection identity mismatch",
    )?;
    if inspection["database_schema_version"].is_null() {
        need(
            !require_initialized
                && inspection["database_backend"] == "sqlite"
                && inspection["database_state"] == "uninitialized",
            "metadata database is not initialized",
        )?;
    } else {
        need(
            inspection["database_schema_version"] == expected_schema
                && inspection["database_state"] == "active",
            "actual metadata database schema differs from candidate",
        )?;
    }
    Ok(inspection)
}

fn install(
    bundle: &mut Bundle,
    dir: &Dir,
    prefix: &Path,
    state: &Path,
) -> Result<serde_json::Value> {
    need(
        !prefix.starts_with(state) && !state.starts_with(prefix),
        "installation and state paths must be separate",
    )?;
    let active = current(dir)?;
    let active_manifest = match active.as_deref() {
        Some(name) => Some(verify_release(&dir.open_dir_nofollow("releases")?, name)?),
        None => None,
    };
    activation_schema(active_manifest.as_ref(), &bundle.manifest)?;
    let candidate_schema = bundle
        .manifest
        .metadata_schema_version
        .ok_or("candidate metadata schema is unknown")?;
    let info = Installation {
        schema_version: 1,
        state: state.to_owned(),
        metadata_schema_version: Some(candidate_schema),
    };
    let first_install = match installation(dir)? {
        Some(existing) => {
            need(
                existing.schema_version == 1 && existing.state == state,
                "state path cannot change during an upgrade",
            )?;
            need(
                existing.metadata_schema_version == Some(candidate_schema),
                "retained state schema differs or is unknown; restore is required before activation",
            )?;
            false
        }
        None => {
            need(
                active.is_none()
                    && dir
                        .symlink_metadata("history.json")
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                "installation record missing while a release history exists",
            )?;
            true
        }
    };
    let state_dir = absolute(state, true)?;
    ensure_state_schema(&state_dir, candidate_schema, first_install)?;
    let data = subdir(&state_dir, "data")?;
    let allow_new_lock = match data.symlink_metadata("state") {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Ok(_) => false,
        Err(error) => return Err(error.into()),
    };
    let _workspace_guard = lock_workspace(&data, allow_new_lock)?;
    if first_install {
        write_new(dir, "installation.json", &serde_json::to_vec(&info)?, 0o600)?;
    }
    match read_private(&state_dir, "config.toml") {
        Ok(_) => (), // Configuration is administrator-owned across all upgrades.
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            let config = format!(
                "[workspace]\nroot={}\n[lo_bridge]\nworkers=2\n[sandbox]\nbackend=\"firecracker-linux\"\nsource_dir=\"/opt/osv-sandbox\"\n",
                serde_json::to_string(&state.join("data"))?
            );
            write_new(&state_dir, "config.toml", config.as_bytes(), 0o600)?;
        }
        Err(e) => return Err(e),
    }
    let releases = subdir(dir, "releases")?;
    let name = bundle.manifest.release.clone();
    if releases
        .symlink_metadata(&name)
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        let staging = ".install.pending";
        if let Ok(old) = releases.open_dir_nofollow(staging) {
            metadata(&old.dir_metadata()?, true)?;
            old.remove_open_dir_all()?;
        }
        let temporary = subdir(&releases, staging)?;
        bundle.file.seek(SeekFrom::Start(bundle.data_offset))?;
        for entry in &bundle.manifest.files {
            let mut parts = entry.path.split('/').collect::<Vec<_>>();
            let file = parts.pop().ok_or("empty entry")?;
            let mut folder = temporary.try_clone()?;
            for part in parts {
                folder = subdir(&folder, part)?;
            }
            let mut opts = options();
            opts.write(true).create_new(true);
            let mut target = folder.open_with(file, &opts)?;
            copy_checked(&mut bundle.file, &mut target, entry)?;
            target.sync_all()?;
            set_mode(&target, entry.mode)?;
            target.sync_all()?;
            sync(&folder)?;
        }
        write_new(&temporary, "bundle.json", &bundle.raw, 0o600)?;
        releases.rename(staging, &releases, &name)?;
        sync(&releases)?;
    }
    let installed = verify_release(&releases, &name)?;
    need(
        serde_json::to_vec(&installed)? == serde_json::to_vec(&bundle.manifest)?,
        "immutable release already exists with different content",
    )?;
    preflight(
        prefix,
        &name,
        bundle
            .manifest
            .metadata_schema_version
            .ok_or("candidate metadata schema is unknown")?,
    )?;
    let activated_before = active.is_some() || dir.symlink_metadata("history.json").is_ok();
    let inspection = inspect_database(prefix, &name, state, candidate_schema, activated_before)?;
    let bin = subdir(dir, "bin")?;
    for (launcher, command) in [
        (
            "lomcp",
            format!("'{}/current/bin/lomcp' \"$@\"", prefix.display()),
        ),
        (
            "lomcp-serve",
            format!(
                "'{}/current/bin/lomcp' serve --config '{}/config.toml' \"$@\"",
                prefix.display(),
                state.display()
            ),
        ),
    ] {
        let body = format!("#!/bin/sh\nexec {command}\n");
        if bin.symlink_metadata(launcher).is_ok() {
            let mut opts = options();
            opts.read(true);
            let file = bin.open_with(launcher, &opts)?;
            use cap_std::fs::MetadataExt;
            let meta = file.metadata()?;
            need(
                meta.is_file()
                    && meta.nlink() == 1
                    && meta.uid() == rustix::process::geteuid().as_raw()
                    && meta.mode() & 0o777 == 0o700,
                "launcher metadata mismatch",
            )?;
            let mut prior = String::new();
            file.take(16384).read_to_string(&mut prior)?;
            need(prior == body, "launcher has local modifications")?;
        } else {
            write_new(&bin, launcher, body.as_bytes(), 0o700)?;
        }
    }
    activate(dir, &name, history(dir)?)?;
    Ok(inspection)
}

fn run() -> Result<serde_json::Value> {
    need(
        cfg!(target_os = "linux"),
        "offline installer requires Linux",
    )?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.as_slice() == ["--version"] {
        return Ok(
            serde_json::json!({"name":"lomcp-install","version":env!("CARGO_PKG_VERSION"),"allocator":crate::ALLOCATOR_NAME}),
        );
    }
    let command = args.first().map(String::as_str).unwrap_or("help");
    if command == "help" || command == "--help" {
        return Ok(
            serde_json::json!({"usage":["PACKAGE.run verify", "PACKAGE.run install --prefix /absolute/path --state /absolute/state", "PACKAGE.run status|rollback|uninstall --prefix /absolute/path"], "dependencies":["Linux", "POSIX /bin/sh for installed launchers"], "uninstall":"preserves all versions, configuration and data"}),
        );
    }
    let mut bundle = Bundle::open()?;
    bundle.verify()?; // Verify every byte before creating anything on disk.
    need(
        bundle.manifest.architecture == std::env::consts::ARCH,
        "bundle architecture mismatch",
    )?;
    if args.as_slice() == ["verify"] {
        return Ok(serde_json::json!({"status":"verified", "bundle":bundle.manifest}));
    }
    let (prefix, state) = match args.as_slice() {
        [c, flag, prefix, state_flag, state]
            if c == "install" && flag == "--prefix" && state_flag == "--state" =>
        {
            (PathBuf::from(prefix), Some(PathBuf::from(state)))
        }
        [c, flag, prefix]
            if matches!(c.as_str(), "status" | "rollback" | "uninstall") && flag == "--prefix" =>
        {
            (PathBuf::from(prefix), None)
        }
        _ => return Err("invalid arguments; run PACKAGE.run --help".into()),
    };
    let dir = absolute(&prefix, command == "install")?;
    let mut opts = options();
    opts.read(true).write(true).create(true);
    let lock = dir.open_with("installer.lock", &opts)?;
    metadata(&lock.metadata()?, false)?;
    let lock = lock.into_std();
    lock.try_lock().map_err(|_| "another installer is active")?;
    let mut database_inspection = None;
    match command {
        "install" => {
            database_inspection = Some(install(
                &mut bundle,
                &dir,
                &prefix,
                state.as_deref().ok_or("state missing")?,
            )?)
        }
        "status" => {
            let rows = history(&dir)?;
            let mut active_schema = None;
            for (index, name) in rows.iter().take(2).enumerate() {
                let manifest = verify_release(&dir.open_dir_nofollow("releases")?, name)?;
                if index == 0 {
                    active_schema = manifest.metadata_schema_version;
                    need(active_schema.is_some(), "active metadata schema is unknown")?;
                }
            }
            verify_installed_state(&dir, active_schema)?;
            if let Some(name) = rows.first() {
                let record = installation(&dir)?.ok_or("installation record is missing")?;
                database_inspection = Some(inspect_database(
                    &prefix,
                    name,
                    &record.state,
                    active_schema.ok_or("active metadata schema is unknown")?,
                    false,
                )?);
            }
        }
        "rollback" => {
            let rows = history(&dir)?;
            let name = rows.get(1).ok_or("no previous version is available")?;
            let releases = dir.open_dir_nofollow("releases")?;
            let candidate = verify_release(&releases, name)?;
            let active = verify_release(&releases, &rows[0])?;
            activation_schema(Some(&active), &candidate)?;
            verify_installed_state(
                &dir,
                Some(
                    candidate
                        .metadata_schema_version
                        .ok_or("candidate metadata schema is unknown")?,
                ),
            )?;
            let record = installation(&dir)?.ok_or("installation record is missing")?;
            let state_dir = absolute(&record.state, false)?;
            let data = state_dir.open_dir_nofollow("data")?;
            metadata(&data.dir_metadata()?, true)?;
            let _workspace_guard = lock_workspace(&data, false)?;
            preflight(
                &prefix,
                name,
                candidate
                    .metadata_schema_version
                    .ok_or("candidate metadata schema is unknown")?,
            )?;
            database_inspection = Some(inspect_database(
                &prefix,
                name,
                &record.state,
                candidate
                    .metadata_schema_version
                    .ok_or("candidate metadata schema is unknown")?,
                true,
            )?);
            activate(&dir, name, rows.clone())?;
        }
        "uninstall" => {
            let _workspace_guard = if let Some(record) = installation(&dir)? {
                let state_dir = absolute(&record.state, false)?;
                let data = state_dir.open_dir_nofollow("data")?;
                metadata(&data.dir_metadata()?, true)?;
                Some(lock_workspace(&data, false)?)
            } else {
                None
            };
            if current(&dir)?.is_some() {
                dir.remove_file("current")?;
            }
            if let Ok(bin) = dir.open_dir_nofollow("bin") {
                metadata(&bin.dir_metadata()?, true)?;
                for name in ["lomcp", "lomcp-serve"] {
                    match bin.remove_file(name) {
                        Ok(()) => (),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                        Err(e) => return Err(e.into()),
                    }
                }
                sync(&bin)?;
            }
            sync(&dir)?;
        }
        _ => unreachable!(),
    }
    Ok(
        serde_json::json!({"status":"ok", "action":command, "current":current(&dir)?, "history":history(&dir)?, "data_preserved":true, "production_release":bundle.manifest.production_release, "database_inspection":database_inspection}),
    )
}

pub fn main() -> std::process::ExitCode {
    match run() {
        Ok(result) => {
            println!("{result}");
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "{}",
                serde_json::json!({"code":"INSTALL_FAILED", "message":error.to_string()})
            );
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            schema_version: 1,
            kind: "lomcp-application".into(),
            release: "test-1".into(),
            architecture: "x86_64".into(),
            version: "0.1.0".into(),
            state_format: 1,
            metadata_schema_version: Some(10),
            production_release: false,
            files: vec![Entry {
                path: "bin/lomcp".into(),
                size: 3,
                sha256: format!("{:x}", Sha256::digest(b"abc")),
                mode: 0o700,
            }],
        }
    }

    #[test]
    fn rejects_ambiguous_paths_and_payload_limits() {
        for path in [
            "/escape",
            "../escape",
            "bin/../escape",
            "bin//lomcp",
            "bin/./lomcp",
            "bundle.json",
            "bin/\\evil",
        ] {
            let mut m = manifest();
            m.files[0].path = path.into();
            assert!(validate(&m).is_err(), "{path}");
        }
        let mut m = manifest();
        m.files.push(m.files[0].clone());
        assert!(validate(&m).is_err());
        let mut m = manifest();
        m.files[0].size = MAX_BUNDLE + 1;
        assert!(validate(&m).is_err());
        let mut m = manifest();
        m.files[0].mode = 0o4755;
        assert!(validate(&m).is_err());
        assert!(validate(&manifest()).is_ok());
    }

    #[test]
    fn rejects_corruption_and_truncation() {
        let entry = &manifest().files[0];
        assert!(copy_checked(&mut &b"abc"[..], &mut Vec::new(), entry).is_ok());
        assert!(copy_checked(&mut &b"abd"[..], &mut Vec::new(), entry).is_err());
        assert!(copy_checked(&mut &b"ab"[..], &mut Vec::new(), entry).is_err());
    }

    #[test]
    fn candidate_preflight_bounds_time_and_output() {
        let mut healthy = Command::new("/bin/sh");
        healthy.arg("-c").arg("printf small");
        let output = bounded_candidate_output(&mut healthy, Duration::from_secs(2)).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"small");

        let mut hung = Command::new("/bin/sh");
        hung.arg("-c").arg("/bin/sleep 5");
        assert!(
            bounded_candidate_output(&mut hung, Duration::from_millis(50))
                .unwrap_err()
                .to_string()
                .contains("timed out")
        );

        let mut flood = Command::new("/bin/sh");
        flood
            .arg("-c")
            .arg(r#"n=0; while [ "$n" -lt 5000 ]; do printf 0123456789abcdef; n=$((n+1)); done"#);
        assert!(
            bounded_candidate_output(&mut flood, Duration::from_secs(3))
                .unwrap_err()
                .to_string()
                .contains("output limit")
        );
    }

    #[test]
    fn schema_activation_refuses_unknown_or_cross_version_before_switch() {
        let current = manifest();
        assert!(activation_schema(None, &current).is_ok());
        assert!(activation_schema(Some(&current), &current).is_ok());
        let mut candidate = manifest();
        candidate.metadata_schema_version = Some(9);
        assert!(activation_schema(Some(&current), &candidate).is_err());
        candidate.metadata_schema_version = None;
        assert!(activation_schema(None, &candidate).is_err());
        assert!(activation_schema(Some(&current), &candidate).is_err());
        assert!(activation_schema(Some(&candidate), &current).is_err());
        candidate.metadata_schema_version = Some(0);
        assert!(validate(&candidate).is_err());
    }

    #[test]
    fn state_schema_lock_survives_prefix_changes_and_rejects_nonempty_legacy_state() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = Dir::open_ambient_dir(temporary.path(), cap_std::ambient_authority()).unwrap();
        ensure_state_schema(&dir, 10, true).unwrap();
        ensure_state_schema(&dir, 10, false).unwrap();
        assert!(ensure_state_schema(&dir, 9, true).is_err());
        dir.remove_file("schema-lock.json").unwrap();
        write_new(&dir, "config.toml", b"retained", 0o600).unwrap();
        assert!(ensure_state_schema(&dir, 10, true).is_err());
        assert!(ensure_state_schema(&dir, 10, false).is_err());
    }

    #[test]
    fn installed_state_requires_matching_record_lock_and_private_layout() {
        let temporary = tempfile::tempdir().unwrap();
        let prefix_path = temporary.path().join("app");
        let state_path = temporary.path().join("state");
        std::fs::create_dir(&prefix_path).unwrap();
        std::fs::create_dir(&state_path).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&prefix_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&state_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let prefix = Dir::open_ambient_dir(&prefix_path, cap_std::ambient_authority()).unwrap();
        let state = Dir::open_ambient_dir(&state_path, cap_std::ambient_authority()).unwrap();
        write_new(
            &prefix,
            "installation.json",
            &serde_json::to_vec(&Installation {
                schema_version: 1,
                state: state_path,
                metadata_schema_version: Some(10),
            })
            .unwrap(),
            0o600,
        )
        .unwrap();
        ensure_state_schema(&state, 10, true).unwrap();
        write_new(&state, "config.toml", b"", 0o600).unwrap();
        let data = subdir(&state, "data").unwrap();
        lock_workspace(&data, true).unwrap();
        assert_eq!(verify_installed_state(&prefix, Some(10)).unwrap(), 10);
        assert!(verify_installed_state(&prefix, Some(9)).is_err());
        replace(
            &state,
            "schema-lock.json",
            br#"{"schema_version":1,"metadata_schema_version":9}"#,
        )
        .unwrap();
        assert!(verify_installed_state(&prefix, Some(10)).is_err());
        replace(
            &state,
            "schema-lock.json",
            br#"{"schema_version":1,"metadata_schema_version":10}"#,
        )
        .unwrap();
        state.remove_file("config.toml").unwrap();
        assert!(verify_installed_state(&prefix, Some(10)).is_err());
        write_new(&state, "config.toml", b"", 0o600).unwrap();
        data.remove_file("service.lock").unwrap();
        assert!(verify_installed_state(&prefix, Some(10)).is_err());
    }

    #[test]
    fn activation_lock_excludes_a_running_workspace() {
        let temporary = tempfile::tempdir().unwrap();
        let state = Dir::open_ambient_dir(temporary.path(), cap_std::ambient_authority()).unwrap();
        let data = subdir(&state, "data").unwrap();
        assert!(lock_workspace(&data, false).is_err());
        let service = lock_workspace(&data, true).unwrap();
        assert!(lock_workspace(&data, false).is_err());
        drop(service);
        assert!(lock_workspace(&data, false).is_ok());
    }

    #[test]
    fn activation_recovers_both_sides_of_interrupted_switch() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = Dir::open_ambient_dir(temporary.path(), cap_std::ambient_authority()).unwrap();
        activate(&dir, "old", vec!["older".into()]).unwrap();
        replace(&dir, "history.json", br#"["new","old","older"]"#).unwrap();
        assert_eq!(history(&dir).unwrap(), ["old", "older"]);
        dir.remove_file("current").unwrap();
        dir.symlink("releases/new", "current").unwrap();
        assert_eq!(history(&dir).unwrap(), ["new", "old", "older"]);
        dir.remove_file("current").unwrap();
        dir.symlink_contents("/etc", "current").unwrap();
        assert!(history(&dir).is_err());
    }
}
