use super::{
    CHUNK_LIMIT, Error, INPUT_FILE_LIMIT, INPUT_TOTAL_LIMIT, OUTPUT_TOTAL_LIMIT, PROTOCOL,
};
use chrono::{DateTime, FixedOffset};
use lomcp_workspace::Digest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Key(String);
impl Key {
    pub fn parse(value: impl Into<String>) -> Result<Self, Error> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        {
            return Err(Error::InvalidRequest);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for Key {
    type Error = Error;
    fn try_from(value: String) -> Result<Self, Error> {
        Self::parse(value)
    }
}
impl From<Key> for String {
    fn from(value: Key) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct JobId(String);
impl JobId {
    pub fn parse(value: impl Into<String>) -> Result<Self, Error> {
        let value = value.into();
        if value.len() != 24 || !lower_hex(&value) {
            return Err(Error::Protocol);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for JobId {
    type Error = Error;
    fn try_from(value: String) -> Result<Self, Error> {
        Self::parse(value)
    }
}
impl From<JobId> for String {
    fn from(value: JobId) -> Self {
        value.0
    }
}

pub(crate) fn lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(crate) fn name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub broker_id: Digest,
    pub tenant_scope: Digest,
}

/// Immutable local intent, durably recorded before any remote submission.
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub scope: Scope,
    pub idempotency_sha256: Digest,
    pub runtime_revision: Digest,
    pub request_sha256: Digest,
    pub remote_id: Option<JobId>,
}
impl Binding {
    pub fn from_request(request: &Request) -> Result<Self, Error> {
        Ok(Self {
            scope: Scope {
                broker_id: request.broker_id.clone(),
                tenant_scope: request.tenant_scope.clone(),
            },
            idempotency_sha256: Digest::of(request.idempotency_key.as_str().as_bytes()),
            runtime_revision: request.runtime_revision.clone(),
            request_sha256: request.request_digest()?,
            remote_id: None,
        })
    }
}
/// Created only after a terminal status is matched to a complete local intent.
#[derive(Debug, Clone)]
pub struct CleanupProof {
    binding: Binding,
    remote_id: JobId,
    state: State,
    submission_fenced: bool,
}
impl CleanupProof {
    pub fn binding(&self) -> &Binding {
        &self.binding
    }
    pub fn remote_id(&self) -> &JobId {
        &self.remote_id
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn submission_fenced(&self) -> bool {
        self.submission_fenced
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: Digest,
}
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Output {
    pub path: String,
    pub max_bytes: u64,
}

/// Fully explicit values avoid depending on remote defaults when computing the
/// request digest. This is an internal provider API, never an MCP argv schema.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub entrypoint: String,
    pub backend: String,
    pub artifact_manifest_sha256: Digest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    #[serde(default, with = "go_bytes")]
    pub stdin: Option<Vec<u8>>,
    pub memory_mib: u32,
    pub vcpus: u32,
    pub timeout_ms: u64,
    pub network: String,
}

mod go_bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(
        bytes: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => serializer.serialize_str(&STANDARD.encode(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|value| STANDARD.decode(value).map_err(D::Error::custom))
            .transpose()
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol: String,
    pub broker_id: Digest,
    pub tenant_scope: Digest,
    pub idempotency_key: Key,
    pub runtime_revision: Digest,
    pub run: Run,
    pub inputs: Vec<File>,
    pub outputs: Vec<Output>,
}
impl Request {
    pub fn validate(&self) -> Result<(), Error> {
        let run = &self.run;
        if self.protocol != PROTOCOL
            || run.backend != "firecracker-linux"
            || run.network != "none"
            || !run.entrypoint.starts_with('/')
            || run.entrypoint.len() > 256
            || run.entrypoint.chars().any(char::is_control)
            || run.entrypoint.contains("..")
            || !(1..=1 << 20).contains(&run.memory_mib)
            || !(1..=64).contains(&run.vcpus)
            || !(1..=1_800_000).contains(&run.timeout_ms)
            || run.args.len() > 64
            || run
                .args
                .iter()
                .any(|a| a.len() > 4096 || a.chars().any(char::is_control))
            || run.args.iter().map(String::len).sum::<usize>() > 32 * 1024
            || run.environment.len() > 32
            || run.environment.iter().any(|(key, value)| {
                key.is_empty()
                    || key.len() > 64
                    || value.len() > 1024
                    || value.contains('\0')
                    || !key.bytes().enumerate().all(|(index, byte)| {
                        byte == b'_'
                            || byte.is_ascii_alphabetic()
                            || index > 0 && byte.is_ascii_digit()
                    })
            })
            || run
                .environment
                .iter()
                .map(|(key, value)| key.len() + value.len())
                .sum::<usize>()
                > 8192
            || (!run.cwd.is_empty()
                && (!run.cwd.starts_with('/')
                    || run.cwd.len() > 1024
                    || run.cwd.chars().any(char::is_control)))
            || run
                .stdin
                .as_ref()
                .is_some_and(|bytes| bytes.len() > 16 * 1024)
            || self.inputs.is_empty()
            || self.inputs.len() > 4
            || self.outputs.is_empty()
            || self.outputs.len() > 16
        {
            return Err(Error::InvalidRequest);
        }
        let mut names = HashSet::new();
        let mut total = 0;
        for file in &self.inputs {
            if !name(&file.path)
                || !names.insert(&file.path)
                || !(1..=INPUT_FILE_LIMIT).contains(&file.size_bytes)
            {
                return Err(Error::InvalidRequest);
            }
            total += file.size_bytes;
        }
        if total > INPUT_TOTAL_LIMIT {
            return Err(Error::InvalidRequest);
        }
        names.clear();
        total = 0;
        for file in &self.outputs {
            if !name(&file.path)
                || !names.insert(&file.path)
                || !(1..=OUTPUT_TOTAL_LIMIT).contains(&file.max_bytes)
            {
                return Err(Error::InvalidRequest);
            }
            total += file.max_bytes;
        }
        if total > OUTPUT_TOTAL_LIMIT {
            return Err(Error::InvalidRequest);
        }
        Ok(())
    }
    /// Go's broker clears the idempotency key before hashing. Field order,
    /// omitempty and HTML/U+2028 escaping must match encoding/json exactly.
    pub fn request_digest(&self) -> Result<Digest, Error> {
        self.validate()?;
        let mut request = self.clone();
        request.idempotency_key = Key(String::new());
        Ok(Digest::of(go_json(&request)?.as_bytes()))
    }
}
pub(crate) fn go_json(value: &impl Serialize) -> Result<String, Error> {
    let text = serde_json::to_string(value).map_err(|_| Error::InvalidRequest)?;
    Ok(text
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029"))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Receiving,
    Queued,
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    Interrupted,
    CleanupPending,
}
impl State {
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::TimedOut | Self::Cancelled | Self::Interrupted
        )
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub idempotency_sha256: Digest,
    pub broker_id: Digest,
    pub tenant_scope: Digest,
    pub id: JobId,
    pub state: State,
    // Empty only for a durable cancel fence that accepted no request.
    pub request_sha256: String,
    pub runtime_revision: Digest,
    pub created_at: DateTime<FixedOffset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<FixedOffset>>,
    pub cleanup_confirmed: bool,
    pub cancel_requested: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub submission_fenced: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<File>,
}
impl Status {
    pub fn scope(&self) -> Scope {
        Scope {
            broker_id: self.broker_id.clone(),
            tenant_scope: self.tenant_scope.clone(),
        }
    }
    pub fn validate_scope(&self, scope: &Scope) -> Result<(), Error> {
        if self.broker_id != scope.broker_id {
            return Err(Error::BrokerMismatch);
        }
        if self.tenant_scope != scope.tenant_scope {
            return Err(Error::ScopeMismatch);
        }
        self.validate()
    }
    pub fn validate(&self) -> Result<(), Error> {
        if self.state.terminal() != self.completed_at.is_some()
            || self.completed_at.is_some_and(|time| time < self.created_at)
            || self.state.terminal() && !self.cleanup_confirmed
            || !self.state.terminal() && self.cleanup_confirmed
            || self.created_at.timestamp() < 0
            || self.duration_ms > 86_400_000
            || self.code.len() > 64
            || !self
                .code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(Error::Protocol);
        }
        if self.submission_fenced {
            if self.state != State::Cancelled
                || !self.cancel_requested
                || !self.request_sha256.is_empty()
                || self.code != "SUBMISSION_CANCELLED"
                || !self.files.is_empty()
                || self.duration_ms != 0
            {
                return Err(Error::Protocol);
            }
        } else if Digest::parse(self.request_sha256.clone()).is_err() {
            return Err(Error::Protocol);
        }
        if self.state == State::Succeeded {
            if self.cancel_requested
                || !self.code.is_empty()
                || self.files.is_empty()
                || self.files.len() > 16
            {
                return Err(Error::Protocol);
            }
            let mut names = HashSet::new();
            let mut total = 0;
            for file in &self.files {
                if !name(&file.path)
                    || !names.insert(&file.path)
                    || !(1..=OUTPUT_TOTAL_LIMIT).contains(&file.size_bytes)
                {
                    return Err(Error::Protocol);
                }
                total += file.size_bytes;
            }
            if total > OUTPUT_TOTAL_LIMIT {
                return Err(Error::Protocol);
            }
        } else if !self.files.is_empty() {
            return Err(Error::Protocol);
        }
        Ok(())
    }
    pub fn validate_binding(&self, binding: &Binding) -> Result<(), Error> {
        self.validate_scope(&binding.scope)?;
        if self.idempotency_sha256 != binding.idempotency_sha256 {
            return Err(Error::Protocol);
        }
        // A key fence accepts no execution. Its current runtime and fresh ID
        // can differ after an upgrade or expiration of completed history.
        if self.submission_fenced {
            return Ok(());
        }
        if binding.remote_id.as_ref().is_some_and(|id| id != &self.id)
            || binding.runtime_revision != self.runtime_revision
            || self.request_sha256 != binding.request_sha256.as_str()
        {
            return Err(Error::Protocol);
        }
        Ok(())
    }
    pub fn cleanup_proof(&self, binding: &Binding) -> Result<CleanupProof, Error> {
        self.validate_binding(binding)?;
        if !self.state.terminal() || !self.cleanup_confirmed {
            return Err(Error::Protocol);
        }
        Ok(CleanupProof {
            binding: binding.clone(),
            remote_id: self.id.clone(),
            state: self.state,
            submission_fenced: self.submission_fenced,
        })
    }
    pub fn validate_outputs(&self, outputs: &[Output]) -> Result<(), Error> {
        self.validate()?;
        if self.state != State::Succeeded
            || self.files.len() != outputs.len()
            || self
                .files
                .iter()
                .zip(outputs)
                .any(|(file, spec)| file.path != spec.path || file.size_bytes > spec.max_bytes)
        {
            return Err(Error::Protocol);
        }
        Ok(())
    }
    pub(crate) fn cleanup_proven(&self) -> bool {
        self.validate().is_ok() && self.state.terminal() && self.cleanup_confirmed
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submitted {
    pub status: Status,
    pub reused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub broker_id: Digest,
    pub tenant_scope: Digest,
    pub protocol: String,
    pub backend: String,
    pub runtime_revision: Digest,
    pub max_input_file_bytes: u64,
    pub max_input_total_bytes: u64,
    pub max_output_total_bytes: u64,
    pub max_chunk_bytes: u64,
    pub max_concurrent: u32,
}
impl Policy {
    pub fn scope(&self) -> Scope {
        Scope {
            broker_id: self.broker_id.clone(),
            tenant_scope: self.tenant_scope.clone(),
        }
    }
    pub fn validate(&self) -> Result<(), Error> {
        if self.protocol != PROTOCOL
            || self.backend != "firecracker-linux"
            || self.max_input_file_bytes != INPUT_FILE_LIMIT
            || self.max_input_total_bytes != INPUT_TOTAL_LIMIT
            || self.max_output_total_bytes != OUTPUT_TOTAL_LIMIT
            || self.max_chunk_bytes != CHUNK_LIMIT
            || !(1..=64).contains(&self.max_concurrent)
        {
            return Err(Error::Protocol);
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    #[serde(default)]
    pub remote_inference_policy: Option<serde_json::Value>,
    #[serde(default)]
    pub port_forward_policy: Option<serde_json::Value>,
    #[serde(default)]
    pub code_runtime: Option<serde_json::Value>,
    #[serde(default)]
    pub code_languages: Vec<String>,
    #[serde(default)]
    pub template_id: String,
    #[serde(default)]
    pub network_fetch_policy: Option<serde_json::Value>,
    pub protocol: String,
    pub backend: String,
    pub workload: String,
    pub stage: String,
    pub guest_result_protocol: String,
    pub artifact_authenticated: bool,
    #[serde(default)]
    pub artifact_manifest_protocol: String,
    #[serde(default)]
    pub artifact_manifest_sha256: String,
    pub allowed_entrypoints: Vec<String>,
    pub methods: Vec<String>,
    pub features: Features,
    pub limits: Limits,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Features {
    #[serde(default)]
    pub remote_inference: bool,
    #[serde(default)]
    pub inference_billing: bool,
    #[serde(default)]
    pub port_preview: bool,
    #[serde(default)]
    pub code_contexts: bool,
    pub network_fetch: bool,
    pub session_listing: bool,
    pub session_timeout_update: bool,
    pub interactive_stdin: bool,
    pub one_shot_job: bool,
    pub argv: bool,
    pub stdout: bool,
    pub stderr: bool,
    pub exit_code: bool,
    pub timeout: bool,
    pub cancellation: bool,
    pub input_files: bool,
    pub stdin: bool,
    pub environment: bool,
    pub working_directory: bool,
    pub streaming_output: bool,
    pub persistent_workspace: bool,
    pub sessions: bool,
    pub background_commands: bool,
    pub session_environment: bool,
    pub session_working_directory: bool,
    pub session_files: bool,
    #[serde(default)]
    pub session_artifacts: bool,
    #[serde(default)]
    pub file_watch: bool,
    #[serde(default)]
    pub recursive_file_watch: bool,
    #[serde(default)]
    pub file_watch_entry: bool,
    pub network_egress: bool,
    pub pause_resume: bool,
    pub snapshots: bool,
    pub port_forward: bool,
    pub warm_pool: bool,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default)]
    pub preview_grants: u64,
    #[serde(default)]
    pub preview_grant_ids: u64,
    #[serde(default)]
    pub preview_ttl_ms: u64,
    #[serde(default)]
    pub preview_requests: u64,
    #[serde(default)]
    pub preview_request_bytes: u64,
    #[serde(default)]
    pub port_connections: u64,
    #[serde(default)]
    pub port_connection_ids: u64,
    #[serde(default)]
    pub port_frame_bytes: u64,
    #[serde(default)]
    pub port_max_bytes: u64,
    #[serde(default)]
    pub port_timeout_ms: u64,
    #[serde(default)]
    pub port_tenant_connections: u64,
    #[serde(default)]
    pub code_contexts: u32,
    #[serde(default)]
    pub code_execution_ids: u32,
    #[serde(default)]
    pub code_source_bytes: u64,
    #[serde(default)]
    pub code_output_bytes: u64,
    #[serde(default)]
    pub code_event_page: u32,
    #[serde(default)]
    pub file_watch_active: u32,
    #[serde(default)]
    pub file_watch_history: u32,
    #[serde(default)]
    pub file_watch_events: u32,
    #[serde(default)]
    pub file_watch_bytes: u64,
    #[serde(default)]
    pub file_watch_page: u32,
    #[serde(default)]
    pub file_watch_directories: u32,
    #[serde(default)]
    pub session_max_lifetime_ms: u64,
    #[serde(default)]
    pub session_list_page_max: u32,
    #[serde(default)]
    pub command_input_chunk_bytes: u64,
    #[serde(default)]
    pub command_input_total_bytes: u64,
    #[serde(default)]
    pub command_input_requests: u32,
    pub max_concurrent: u32,
    pub max_arguments: u32,
    pub max_argument_bytes: u64,
    #[serde(default)]
    pub max_env_entries: u32,
    #[serde(default)]
    pub max_env_bytes: u64,
    #[serde(default)]
    pub max_stdin_bytes: u64,
    pub max_input_files: u32,
    pub max_input_bytes: u64,
    pub max_output_bytes: u64,
    pub max_timeout_ms: u64,
    pub min_memory_mib: u32,
    pub max_memory_mib: u32,
    pub max_vcpus: u32,
    pub session_max_ttl_ms: u64,
    pub session_file_max_bytes: u64,
    #[serde(default)]
    pub session_artifact_count: u64,
    #[serde(default)]
    pub session_artifact_depth: u64,
    #[serde(default)]
    pub session_artifact_entries: u64,
    #[serde(default)]
    pub session_artifact_max_bytes: u64,
    #[serde(default)]
    pub session_artifact_path_bytes: u64,
    #[serde(default)]
    pub session_artifact_read_bytes: u64,
    pub command_history: u32,
    pub command_output_events: u32,
    pub command_output_bytes: u64,
}
impl Capabilities {
    pub fn validate_documents(&self, entrypoint: &str) -> Result<(), Error> {
        const METHODS: [&str; 7] = [
            "GET /v1/document-policy",
            "POST /v1/document-jobs",
            "POST /v1/document-jobs/lookup",
            "POST /v1/document-jobs/cancel",
            "GET /v1/document-jobs/{id}",
            "POST /v1/document-jobs/{id}/cancel",
            "GET /v1/document-jobs/{id}/artifacts/{index}",
        ];
        if self.protocol != "osv-sandbox-capabilities/v1"
            || self.backend != "firecracker-linux"
            || self.workload != "linux-process"
            || self.stage != "production"
            || !self.artifact_authenticated
            || ![
                "osv-sandbox-artifacts/v1",
                "osv-sandbox-artifacts/v2",
                "osv-sandbox-artifacts/v3",
                "osv-sandbox-artifacts/v4",
                "osv-sandbox-artifacts/v5",
                "osv-sandbox-artifacts/v6",
                "osv-sandbox-artifacts/v7",
                "osv-sandbox-artifacts/v8",
            ]
            .contains(&self.artifact_manifest_protocol.as_str())
            || Digest::parse(self.artifact_manifest_sha256.clone()).is_err()
            || !self.features.one_shot_job
            || !self.features.cancellation
            || !self.features.input_files
            || self.features.network_egress
            || self.allowed_entrypoints.len() > 128
            || self.methods.len() > 64
            || !self.allowed_entrypoints.iter().any(|p| p == entrypoint)
            || !METHODS
                .iter()
                .all(|method| self.methods.iter().any(|item| item == method))
            || !(1..=64).contains(&self.limits.max_concurrent)
            || self.limits.min_memory_mib == 0
            || self.limits.max_memory_mib < self.limits.min_memory_mib
            || self.limits.max_vcpus == 0
            || self.limits.max_timeout_ms == 0
        {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
}
