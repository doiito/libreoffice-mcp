//! Strict operator configuration. No request may override process ceilings.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("configuration exceeds byte budget or is not valid TOML")]
    Parse,
    #[error("invalid configuration field: {0}")]
    Invalid(&'static str),
    #[error("configuration enables an unimplemented capability: {0}")]
    Unsupported(&'static str),
    #[error("configuration file cannot be read")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub database: Database,
    pub storage: lomcp_workspace::StorageConfig,
    pub server: Server,
    pub workspace: Workspace,
    pub fidelity: Fidelity,
    pub llm: Llm,
    pub lo_bridge: LibreOffice,
    pub sandbox: Sandbox,
}

impl Config {
    pub fn parse(input: &str) -> Result<Self, Error> {
        if input.len() > 64 * 1024 {
            return Err(Error::Parse);
        }
        let config: Self = toml::from_str(input).map_err(|_| Error::Parse)?;
        config.validate()?;
        Ok(config)
    }
    /// Overrides are explicitly provided by the entrypoint, making tests and
    /// embedded use independent of unrelated process environment variables.
    pub fn with_overrides(
        mut self,
        env: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self, Error> {
        for (key, value) in env {
            // The entrypoint passes the LOMCP_* namespace here. A provider
            // secret is consumed later by Runtime::open and must not become a
            // Config field or be mistaken for a public operator override.
            if self
                .llm
                .provider
                .as_ref()
                .is_some_and(|provider| provider.api_key_env == key)
            {
                continue;
            }
            match key.as_str() {
                "LOMCP_LO_WORKERS" => {
                    self.lo_bridge.workers = value
                        .parse()
                        .map_err(|_| Error::Invalid("lo_bridge.workers"))?
                }
                "LOMCP_MAX_CONCURRENCY" => {
                    self.server.max_concurrency = value
                        .parse()
                        .map_err(|_| Error::Invalid("server.max_concurrency"))?
                }
                "LOMCP_WORKSPACE_ROOT" => self.workspace.root = value.into(),
                "LOMCP_SOFFICE_PATH" => self.lo_bridge.soffice_path = value,
                "LOMCP_LO_CONVERT_TIMEOUT_SECS" => {
                    self.lo_bridge.convert_timeout_secs = value
                        .parse()
                        .map_err(|_| Error::Invalid("lo_bridge.convert_timeout_secs"))?
                }
                _ => return Err(Error::Invalid("environment override name")),
            }
        }
        self.validate()?;
        Ok(self)
    }
    pub fn load(path: &Path) -> Result<Self, Error> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(64 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Parse)?;
        let mut config = Self::parse(text)?;
        // A relative root is relative to the configuration file, not the Host's
        // accidental current working directory. Root symlinks remain refused.
        if config.workspace.root.is_relative() {
            config.workspace.root = path
                .canonicalize()?
                .parent()
                .ok_or(Error::Invalid("configuration path"))?
                .join(&config.workspace.root);
        }
        if let lomcp_workspace::StorageConfig::S3(storage) = &mut config.storage
            && storage.credentials_file.is_relative()
        {
            storage.credentials_file = path
                .canonicalize()?
                .parent()
                .ok_or(Error::Invalid("configuration path"))?
                .join(&storage.credentials_file);
        }
        if let Some(database) = config.database.external_mut() {
            let directory = path
                .canonicalize()?
                .parent()
                .ok_or(Error::Invalid("configuration path"))?
                .to_path_buf();
            if database.credentials_file.is_relative() {
                database.credentials_file = directory.join(&database.credentials_file);
            }
            if let Some(ca_file) = database.ca_file.as_mut()
                && ca_file.is_relative()
            {
                *ca_file = directory.join(&*ca_file);
            }
        }
        Ok(config)
    }
    pub fn validate(&self) -> Result<(), Error> {
        self.database.validate()?;
        self.storage
            .validate()
            .map_err(|_| Error::Invalid("storage"))?;
        if self.server.transport != ["stdio"] {
            return Err(Error::Unsupported("server.transport"));
        }
        if !(1..=256).contains(&self.server.max_concurrency) {
            return Err(Error::Invalid("server.max_concurrency"));
        }
        if !(1..=600).contains(&self.server.startup_timeout_secs)
            || !(1..=60).contains(&self.server.maintenance_timeout_secs)
            || !(1..=120).contains(&self.server.shutdown_timeout_secs)
        {
            return Err(Error::Invalid("server lifecycle timeouts"));
        }
        if !(1..=3000).contains(&self.server.sync_fast_path_ms) {
            return Err(Error::Invalid("server.sync_fast_path_ms"));
        }
        if self.workspace.root.as_os_str().is_empty()
            || !(1..=50).contains(&self.workspace.max_upload_mb)
            || !(1..=365).contains(&self.workspace.artifact_retention_days)
        {
            return Err(Error::Invalid("workspace"));
        }
        if !self.fidelity.reject_signed
            || !self.fidelity.reject_macro
            || self.fidelity.allow_strict_ooxml
        {
            return Err(Error::Unsupported("fidelity policy relaxation"));
        }
        if self.llm.opt_in_default || !self.llm.redact_context {
            return Err(Error::Unsupported("llm unsafe defaults"));
        }
        if !(1..=32768).contains(&self.llm.context_budget_tokens)
            || !(1..=100).contains(&self.llm.batch_tags_per_request)
            || self.llm.output_reserve_tokens == 0
            || self.llm.output_reserve_tokens >= self.llm.context_budget_tokens
            || !(1..=10_000_000).contains(&self.llm.max_job_tokens)
            || !(1..=1_000_000_000_000).contains(&self.llm.daily_token_budget)
            || !(1..=300).contains(&self.llm.request_timeout_secs)
            || !(1..=100_000).contains(&self.llm.max_retained_calls_global)
            || !(1..=self.llm.max_retained_calls_global)
                .contains(&self.llm.max_retained_calls_per_tenant)
        {
            return Err(Error::Invalid("llm budget"));
        }
        if lomcp_suggest::plan::PromptAsset::load(&self.llm.prompt_version).is_err() {
            return Err(Error::Invalid("llm prompt_version"));
        }
        if lomcp_suggest::Policy::new(&self.llm.high_risk_patterns, self.llm.allow_assumed).is_err()
        {
            return Err(Error::Invalid("llm risk policy"));
        }
        if !(1..=3650).contains(&self.llm.audit_retention_days)
            || !(1..=256).contains(&self.llm.audit_global_mb)
            || !(1..=self.llm.audit_global_mb).contains(&self.llm.audit_tenant_mb)
            || !(1..=self.llm.audit_tenant_mb).contains(&self.llm.audit_job_mb)
            || !(1..=50_000).contains(&self.llm.audit_global_rows)
            || !(1..=self.llm.audit_global_rows).contains(&self.llm.audit_tenant_rows)
        {
            return Err(Error::Invalid("llm audit policy"));
        }
        if let Some(provider) = &self.llm.provider
            && provider.validate().is_err()
        {
            return Err(Error::Invalid("llm provider"));
        }
        if self.llm.enabled && self.llm.provider.is_none() {
            return Err(Error::Invalid("llm provider"));
        }
        self.lo_bridge.validate()?;
        self.sandbox.validate()
    }
    /// Public MCP resource uses a whitelist, not serialized operator config.
    pub fn public_view(&self) -> PublicConfig {
        PublicConfig {
            database_backend: self.database.backend().into(),
            sandbox_backend: self.sandbox.backend.clone(),
            sandbox_endpoint_configured: self.sandbox.endpoint.is_some(),
            transport: self.server.transport.clone(),
            native_concurrency: self.server.max_concurrency,
            lo_workers: self.lo_bridge.workers,
            lo_queue_capacity: self.lo_bridge.max_queue,
            sync_fast_path_ms: self.server.sync_fast_path_ms,
            max_upload_mb: self.workspace.max_upload_mb,
            llm_opt_in_default: self.llm.opt_in_default,
        }
    }
}

/// Operator-only metadata database selection. Connection endpoints and secret
/// paths are deliberately excluded from `PublicConfig`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "backend", rename_all = "lowercase", deny_unknown_fields)]
pub enum Database {
    Sqlite {},
    Postgresql(ExternalDatabase),
    Mariadb(ExternalDatabase),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalDatabase {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub credentials_file: PathBuf,
    #[serde(default)]
    pub tls: DatabaseTls,
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
    #[serde(default)]
    pub allow_insecure_loopback: bool,
    #[serde(default = "default_database_connect_timeout")]
    pub connect_timeout_secs: u64,
    #[serde(default = "default_database_statement_timeout")]
    pub statement_timeout_secs: u64,
    #[serde(default = "default_database_connections")]
    pub max_connections: u16,
}

/// Private database authentication material. Deliberately neither cloneable
/// nor serializable; debug output is permanently redacted and owned strings
/// are zeroed on drop.
pub struct DatabaseCredentials {
    username: Zeroizing<String>,
    password: Zeroizing<String>,
}

impl std::fmt::Debug for DatabaseCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DatabaseCredentials")
            .field("username", &"[REDACTED]")
            .field("password", &"[REDACTED]")
            .finish()
    }
}

impl DatabaseCredentials {
    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn password(&self) -> &str {
        &self.password
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDatabaseCredentials {
    username: String,
    password: String,
}

impl ExternalDatabase {
    /// Load the separate 0600 JSON secret after `Config::load` has resolved its
    /// path. Parsing errors intentionally collapse to one non-secret-bearing
    /// configuration error.
    pub fn load_credentials(&self) -> Result<DatabaseCredentials, Error> {
        let bytes = lomcp_workspace::read_private_file(&self.credentials_file, 16 * 1024)
            .map_err(|_| Error::Invalid("database credentials"))?;
        let raw: RawDatabaseCredentials =
            serde_json::from_slice(&bytes).map_err(|_| Error::Invalid("database credentials"))?;
        let valid_username = (1..=63).contains(&raw.username.len())
            && raw
                .username
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
        let valid_password = (1..=1024).contains(&raw.password.len())
            && raw
                .password
                .chars()
                .all(|character| character != '\0' && !character.is_control());
        if !valid_username || !valid_password {
            return Err(Error::Invalid("database credentials"));
        }
        Ok(DatabaseCredentials {
            username: Zeroizing::new(raw.username),
            password: Zeroizing::new(raw.password),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DatabaseTls {
    #[default]
    VerifyFull,
    Disable,
}

fn default_database_connect_timeout() -> u64 {
    10
}
fn default_database_statement_timeout() -> u64 {
    30
}
fn default_database_connections() -> u16 {
    8
}

impl Default for Database {
    fn default() -> Self {
        Self::Sqlite {}
    }
}

impl Database {
    pub fn backend(&self) -> &'static str {
        match self {
            Self::Sqlite {} => "sqlite",
            Self::Postgresql(_) => "postgresql",
            Self::Mariadb(_) => "mariadb",
        }
    }

    pub fn external(&self) -> Option<&ExternalDatabase> {
        match self {
            Self::Sqlite {} => None,
            Self::Postgresql(value) | Self::Mariadb(value) => Some(value),
        }
    }

    fn external_mut(&mut self) -> Option<&mut ExternalDatabase> {
        match self {
            Self::Sqlite {} => None,
            Self::Postgresql(value) | Self::Mariadb(value) => Some(value),
        }
    }

    fn validate(&self) -> Result<(), Error> {
        let Some(config) = self.external() else {
            return Ok(());
        };
        let valid_dns = !config.host.is_empty()
            && config.host.len() <= 253
            && config.host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && label.as_bytes()[0].is_ascii_alphanumeric()
                    && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            });
        let valid_host = config.host.parse::<std::net::IpAddr>().is_ok() || valid_dns;
        let valid_name = (1..=63).contains(&config.database.len())
            && config.database.as_bytes()[0].is_ascii_alphanumeric()
            && config
                .database
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        let loopback = config.host.eq_ignore_ascii_case("localhost")
            || config
                .host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback());
        if !valid_host
            || config.port == 0
            || !valid_name
            || config.credentials_file.as_os_str().is_empty()
            || config
                .ca_file
                .as_ref()
                .is_some_and(|path| path.as_os_str().is_empty())
            || !(1..=120).contains(&config.connect_timeout_secs)
            || !(1..=300).contains(&config.statement_timeout_secs)
            || !(2..=32).contains(&config.max_connections)
            || config.tls == DatabaseTls::Disable && (!config.allow_insecure_loopback || !loopback)
            || config.tls == DatabaseTls::Disable && config.ca_file.is_some()
            || config.tls == DatabaseTls::VerifyFull && config.allow_insecure_loopback
        {
            return Err(Error::Invalid("database"));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub transport: Vec<String>,
    pub max_concurrency: usize,
    pub sync_fast_path_ms: u64,
    pub startup_timeout_secs: u64,
    pub maintenance_timeout_secs: u64,
    pub shutdown_timeout_secs: u64,
}
impl Default for Server {
    fn default() -> Self {
        Self {
            transport: vec!["stdio".into()],
            max_concurrency: 4,
            sync_fast_path_ms: 3000,
            startup_timeout_secs: 60,
            maintenance_timeout_secs: 5,
            shutdown_timeout_secs: 15,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workspace {
    pub root: PathBuf,
    pub max_upload_mb: usize,
    pub artifact_retention_days: u32,
}
impl Default for Workspace {
    fn default() -> Self {
        Self {
            root: "./lomcp-data".into(),
            max_upload_mb: 50,
            artifact_retention_days: 7,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fidelity {
    pub reject_signed: bool,
    pub reject_macro: bool,
    pub allow_strict_ooxml: bool,
}
impl Default for Fidelity {
    fn default() -> Self {
        Self {
            reject_signed: true,
            reject_macro: true,
            allow_strict_ooxml: false,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Llm {
    pub enabled: bool,
    pub opt_in_default: bool,
    pub context_budget_tokens: u32,
    pub batch_tags_per_request: u32,
    pub output_reserve_tokens: u32,
    pub max_job_tokens: u64,
    pub high_risk_patterns: Vec<String>,
    pub allow_assumed: bool,
    pub daily_token_budget: u64,
    pub redact_context: bool,
    pub request_timeout_secs: u64,
    pub prompt_version: String,
    pub max_retained_calls_global: u32,
    pub max_retained_calls_per_tenant: u32,
    pub audit_retention_days: u16,
    pub audit_global_mb: u64,
    pub audit_tenant_mb: u64,
    pub audit_job_mb: u64,
    pub audit_global_rows: u32,
    pub audit_tenant_rows: u32,
    pub provider: Option<lomcp_suggest::provider::HttpConfig>,
}
impl Default for Llm {
    fn default() -> Self {
        Self {
            enabled: false,
            opt_in_default: false,
            context_budget_tokens: 8192,
            batch_tags_per_request: 40,
            output_reserve_tokens: 2048,
            max_job_tokens: 32768,
            high_risk_patterns: [
                "金额",
                "日期",
                "签名",
                "盖章",
                "身份证",
                "税号",
                "账号",
                "甲方",
                "乙方",
            ]
            .map(String::from)
            .into(),
            allow_assumed: false,
            daily_token_budget: 2000000,
            redact_context: true,
            request_timeout_secs: 300,
            prompt_version: "1.0.0".into(),
            max_retained_calls_global: 100000,
            max_retained_calls_per_tenant: 10000,
            audit_retention_days: 90,
            audit_global_mb: 128,
            audit_tenant_mb: 32,
            audit_job_mb: 16,
            audit_global_rows: 8192,
            audit_tenant_rows: 2048,
            provider: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LibreOffice {
    pub soffice_path: String,
    /// Shared across all sessions/clones; applied at service startup.
    pub workers: usize,
    pub max_queue: usize,
    pub memory_watermark_mb: u64,
    pub recycle_after_tasks: u32,
    pub profile_ttl_secs: u64,
    pub convert_timeout_secs: u64,
    pub terminate_grace_secs: u64,
    pub sidecar: String,
    pub max_buffered_mb: usize,
}
impl Default for LibreOffice {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        Self {
            soffice_path: "auto".into(),
            workers: cpus.saturating_sub(1).clamp(1, 2),
            max_queue: 128,
            memory_watermark_mb: 600,
            recycle_after_tasks: 100,
            profile_ttl_secs: 3600,
            convert_timeout_secs: 60,
            terminate_grace_secs: 5,
            sidecar: "off".into(),
            max_buffered_mb: 256,
        }
    }
}
impl LibreOffice {
    pub fn validate(&self) -> Result<(), Error> {
        if !(1..=64).contains(&self.workers) {
            return Err(Error::Invalid("lo_bridge.workers"));
        }
        if !(1..=4096).contains(&self.max_queue) {
            return Err(Error::Invalid("lo_bridge.max_queue"));
        }
        if !(128..=65536).contains(&self.memory_watermark_mb) {
            return Err(Error::Invalid("lo_bridge.memory_watermark_mb"));
        }
        if !(1..=100000).contains(&self.recycle_after_tasks)
            || !(1..=86400).contains(&self.profile_ttl_secs)
        {
            return Err(Error::Invalid("lo_bridge.recycle"));
        }
        if !(1..=1800).contains(&self.convert_timeout_secs) || self.terminate_grace_secs > 30 {
            return Err(Error::Invalid("lo_bridge.timeout"));
        }
        if self.sidecar != "off" {
            return Err(Error::Unsupported("lo_bridge.sidecar"));
        }
        if self.soffice_path != "auto"
            && (!self.soffice_path.starts_with('/')
                || self.soffice_path.contains('\\')
                || self.soffice_path.chars().any(char::is_control))
        {
            return Err(Error::Invalid("lo_bridge.soffice_path"));
        }
        if !(50..=4096).contains(&self.max_buffered_mb) {
            return Err(Error::Invalid("lo_bridge.max_buffered_mb"));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct PublicConfig {
    pub database_backend: String,
    pub sandbox_backend: String,
    pub sandbox_endpoint_configured: bool,
    pub transport: Vec<String>,
    pub native_concurrency: usize,
    pub lo_workers: usize,
    pub lo_queue_capacity: usize,
    pub sync_fast_path_ms: u64,
    pub max_upload_mb: usize,
    pub llm_opt_in_default: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configured_provider_secret_name_is_not_an_override_or_public_value() {
        let mut config = Config::default();
        config.llm.provider = Some(lomcp_suggest::provider::HttpConfig {
            protocol: lomcp_suggest::provider::Protocol::OpenAiChat,
            endpoint: "http://127.0.0.1:1234/v1/chat/completions".into(),
            model: "operator-model".into(),
            api_key_env: "LOMCP_TEST_LLM_KEY".into(),
            format: lomcp_suggest::provider::Format::JsonSchema,
            openai_token_field: Default::default(),
            allow_loopback_http: true,
            timeout_secs: 30,
            anthropic_version: None,
        });
        config
            .clone()
            .with_overrides([("LOMCP_TEST_LLM_KEY".into(), "not-stored".into())])
            .unwrap();
        assert!(matches!(
            config.with_overrides([("LOMCP_UNKNOWN_SECRET".into(), "value".into())]),
            Err(Error::Invalid("environment override name"))
        ));
    }
    #[test]
    fn storage_lifecycle_budgets_have_strict_operator_bounds() {
        let config = Config::parse("").unwrap();
        assert_eq!(config.server.startup_timeout_secs, 60);
        assert_eq!(config.server.maintenance_timeout_secs, 5);
        assert_eq!(config.server.shutdown_timeout_secs, 15);
        for (field, max) in [
            ("startup_timeout_secs", 600),
            ("maintenance_timeout_secs", 60),
            ("shutdown_timeout_secs", 120),
        ] {
            for valid in [1, max] {
                assert!(Config::parse(&format!("[server]\n{field}={valid}")).is_ok());
            }
            for invalid in [
                "0".into(),
                "-1".into(),
                "1.5".into(),
                "\"5\"".into(),
                (max + 1).to_string(),
            ] {
                assert!(Config::parse(&format!("[server]\n{field}={invalid}")).is_err());
            }
        }
        let view = serde_json::to_string(&config.public_view()).unwrap();
        assert!(!view.contains("timeout_secs"));
    }
    #[test]
    fn external_database_configuration_is_strict_and_publicly_redacted() {
        let postgresql = r#"
[database]
backend = "postgresql"
host = "db.internal.example"
port = 5432
database = "lomcp_production"
credentials_file = "./database-credentials.json"
tls = "verify-full"
ca_file = "./database-ca.pem"
connect_timeout_secs = 10
statement_timeout_secs = 30
max_connections = 8
"#;
        let config = Config::parse(postgresql).unwrap();
        assert_eq!(config.database.backend(), "postgresql");
        let public = serde_json::to_string(&config.public_view()).unwrap();
        assert!(public.contains("\"database_backend\":\"postgresql\""));
        for private in [
            "db.internal.example",
            "lomcp_production",
            "database-credentials",
            "database-ca",
            "5432",
        ] {
            assert!(!public.contains(private));
        }

        let loopback = r#"
[database]
backend = "mariadb"
host = "127.0.0.1"
port = 3306
database = "lomcp_test"
credentials_file = "./database-credentials.json"
tls = "disable"
allow_insecure_loopback = true
max_connections = 8
"#;
        assert_eq!(
            Config::parse(loopback).unwrap().database.backend(),
            "mariadb"
        );
        for invalid in [
            loopback.replace("127.0.0.1", "database.example"),
            loopback.replace(
                "allow_insecure_loopback = true",
                "allow_insecure_loopback = false",
            ),
            loopback.replace("port = 3306", "port = 0"),
            loopback.replace("lomcp_test", "-invalid"),
            loopback.replace("max_connections = 8", "max_connections = 33"),
            loopback.replace("max_connections = 8", "max_connections = 1"),
            postgresql.replace("db.internal.example", "-bad.example"),
            postgresql.replace("tls = \"verify-full\"", "tls = \"disable\""),
            postgresql.replace(
                "credentials_file = \"./database-credentials.json\"",
                "credentials_file = \"\"",
            ),
        ] {
            assert!(Config::parse(&invalid).is_err(), "{invalid}");
        }
        assert_eq!(Config::parse("").unwrap().database.backend(), "sqlite");
    }
    #[cfg(unix)]
    #[test]
    fn external_database_credentials_are_private_bounded_and_redacted() {
        use std::os::unix::fs::PermissionsExt;

        let temporary = tempfile::tempdir().unwrap();
        let credentials = temporary.path().join("database-credentials.json");
        std::fs::write(
            &credentials,
            r#"{"username":"lomcp_service","password":"p@ss word:秘密"}"#.as_bytes(),
        )
        .unwrap();
        std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o600)).unwrap();
        let configuration = temporary.path().join("lomcp.toml");
        std::fs::write(
            &configuration,
            "[database]\nbackend='postgresql'\nhost='127.0.0.1'\nport=5432\ndatabase='lomcp_test'\ncredentials_file='database-credentials.json'\ntls='disable'\nallow_insecure_loopback=true\n",
        )
        .unwrap();
        let config = Config::load(&configuration).unwrap();
        let external = config.database.external().unwrap();
        assert!(external.credentials_file.is_absolute());
        let loaded = external.load_credentials().unwrap();
        assert_eq!(loaded.username(), "lomcp_service");
        assert_eq!(loaded.password(), "p@ss word:秘密");
        let debug = format!("{loaded:?}");
        assert!(!debug.contains("lomcp_service"));
        assert!(!debug.contains("秘密"));

        std::fs::write(
            &credentials,
            br#"{"username":"lomcp_service","password":"secret","extra":true}"#,
        )
        .unwrap();
        assert!(external.load_credentials().is_err());
        std::fs::set_permissions(&credentials, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(external.load_credentials().is_err());
    }
    #[test]
    fn original_defaults_are_bounded_and_lo_workers_are_configurable() {
        let config = Config::parse("").unwrap();
        assert!((1..=2).contains(&config.lo_bridge.workers));
        assert_eq!(config.server.max_concurrency, 4);
        for count in [1, 2, 4, 64] {
            assert_eq!(
                Config::parse(&format!("[lo_bridge]\nworkers={count}"))
                    .unwrap()
                    .lo_bridge
                    .workers,
                count
            );
        }
        for invalid in ["0", "-1", "65", "1.5", "\"4\""] {
            assert!(Config::parse(&format!("[lo_bridge]\nworkers={invalid}")).is_err());
        }
    }
    #[test]
    fn unknown_options_and_unsupported_security_modes_are_refused() {
        for input in [
            "typo=1",
            "[lo_bridge]\nworker=2",
            "[server]\nmax_concurrency=0",
            "[server]\ntransport=['http']",
            "[fidelity]\nreject_macro=false",
            "[llm]\nopt_in_default=true",
            "[lo_bridge]\nsidecar='experimental'",
            "[lo_bridge]\nsoffice_path='relative'",
            "[lo_bridge]\nmax_queue=0",
        ] {
            assert!(Config::parse(input).is_err(), "{input}");
        }
        assert!(Config::parse(&" ".repeat(65537)).is_err());
    }
    #[test]
    fn explicit_overrides_are_validated_and_public_view_has_no_operator_paths() {
        let config=Config::parse("[workspace]\nroot='/private/operator-documents'\n[lo_bridge]\nsoffice_path='/private/bin/soffice'").unwrap()
            .with_overrides([("LOMCP_LO_WORKERS".into(),"4".into())]).unwrap();
        assert_eq!(config.lo_bridge.workers, 4);
        let public = serde_json::to_string(&config.public_view()).unwrap();
        assert!(public.contains("\"lo_workers\":4"));
        assert!(!public.contains("/private"));
        assert!(
            config
                .clone()
                .with_overrides([("LOMCP_LO_WORKERS".into(), "0".into())])
                .is_err()
        );
        assert!(
            config
                .with_overrides([("LOMCP_LO_WORKER".into(), "4".into())])
                .is_err()
        );
    }
    #[test]
    fn llm_provider_is_operator_owned_strict_and_absent_from_public_view() {
        let provider = r#"
[llm.provider]
protocol = "open_ai_chat"
endpoint = "https://api.example.test/v1/chat/completions"
model = "reviewed-model-v1"
api_key_env = "LOMCP_PROVIDER_KEY"
format = "json_schema"
allow_loopback_http = false
timeout_secs = 30
"#;
        let staged = Config::parse(provider).unwrap();
        assert!(!staged.llm.enabled);
        assert!(staged.llm.provider.is_some());
        let enabled = Config::parse(&format!("[llm]\nenabled=true\n{provider}"));
        assert!(enabled.is_ok());
        assert!(Config::parse("[llm]\nenabled=true").is_err());

        let public = serde_json::to_string(&staged.public_view()).unwrap();
        for private in [
            "api.example.test",
            "reviewed-model-v1",
            "LOMCP_PROVIDER_KEY",
            "provider",
        ] {
            assert!(!public.contains(private));
        }

        for invalid in [
            provider.replace("https://", "http://"),
            provider.replace("api.example.test", "user:password@api.example.test"),
            provider.replace("/v1/chat/completions", "/v1/chat/completions?q=1"),
            provider.replace("LOMCP_PROVIDER_KEY", "1-BAD"),
            provider.replace("reviewed-model-v1", "model with spaces"),
            provider
                .replace("json_schema", "json_object")
                .replace("open_ai_chat", "anthropic_messages"),
        ] {
            assert!(Config::parse(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn llm_prompt_budget_and_private_audit_limits_are_fail_closed() {
        for invalid in [
            "prompt_version='latest'",
            "output_reserve_tokens=8192",
            "max_job_tokens=10000001",
            "request_timeout_secs=301",
            "max_retained_calls_per_tenant=100001",
            "audit_retention_days=0",
            "audit_global_mb=257",
            "audit_tenant_mb=129",
            "audit_job_mb=33",
            "audit_global_rows=50001",
            "audit_tenant_rows=8193",
            "high_risk_patterns=['(']",
        ] {
            assert!(
                Config::parse(&format!("[llm]\n{invalid}")).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn checked_in_operator_example_remains_strictly_parseable() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/lomcp.example.toml");
        let input = std::fs::read_to_string(path).unwrap();
        let config = Config::parse(&input).unwrap();
        assert!(!config.llm.enabled);
        assert!(config.llm.provider.is_none());
        assert_eq!(config.llm.prompt_version, "1.0.0");
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sandbox {
    pub backend: String,
    pub source_dir: Option<PathBuf>,
    pub endpoint: Option<String>,
    pub ca_file: Option<PathBuf>,
    pub client_cert_file: Option<PathBuf>,
    pub client_key_file: Option<PathBuf>,
    pub bearer_token_file: Option<PathBuf>,
}
impl Default for Sandbox {
    fn default() -> Self {
        Self {
            backend: "firecracker-linux".into(),
            source_dir: None,
            endpoint: None,
            ca_file: None,
            client_cert_file: None,
            client_key_file: None,
            bearer_token_file: None,
        }
    }
}
impl Sandbox {
    pub fn validate(&self) -> Result<(), Error> {
        if self.backend != "firecracker-linux" {
            return Err(Error::Unsupported("sandbox.backend"));
        }
        if self
            .source_dir
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(Error::Invalid("sandbox.source_dir"));
        }
        if let Some(endpoint) = &self.endpoint {
            let authority = endpoint
                .strip_prefix("https://")
                .ok_or(Error::Invalid("sandbox.endpoint"))?
                .trim_end_matches('/');
            let (host, port) = authority
                .split_once(':')
                .map_or((authority, None), |(host, port)| (host, Some(port)));
            if host.is_empty()
                || host.len() > 253
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
                || port.is_some_and(|p| p.parse::<u16>().map_or(true, |v| v == 0))
            {
                return Err(Error::Invalid("sandbox.endpoint"));
            }
            for path in [
                &self.ca_file,
                &self.client_cert_file,
                &self.client_key_file,
                &self.bearer_token_file,
            ] {
                if !path.as_ref().is_some_and(|p| p.is_absolute()) {
                    return Err(Error::Invalid("sandbox mTLS/auth files"));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod sandbox_tests {
    use super::*;
    #[test]
    fn only_firecracker_linux_is_accepted_and_https_requires_mtls_files() {
        assert_eq!(
            Config::parse("").unwrap().sandbox.backend,
            "firecracker-linux"
        );
        for backend in ["firecracker", "qemu", "osv", "bubblewrap", "none"] {
            assert!(Config::parse(&format!("[sandbox]\nbackend='{backend}'")).is_err());
        }
        assert!(Config::parse("[sandbox]\nendpoint='http://sandbox.example'").is_err());
        assert!(Config::parse("[sandbox]\nendpoint='https://sandbox.example'").is_err());
        let private = std::env::current_dir().unwrap().join("private-tls-test");
        let file = serde_json::to_string(&private.join("credential-file")).unwrap();
        let config=Config::parse(&format!("[sandbox]\nendpoint='https://sandbox.example:8443'\nca_file={file}\nclient_cert_file={file}\nclient_key_file={file}\nbearer_token_file={file}")).unwrap();
        let public = serde_json::to_string(&config.public_view()).unwrap();
        assert!(!public.contains("private-tls-test"));
        assert!(!public.contains("sandbox.example"));
        assert!(public.contains("firecracker-linux"));
    }
}
