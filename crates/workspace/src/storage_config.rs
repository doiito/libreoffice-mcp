use crate::Error;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Operator-only configuration; never serialize this as an MCP resource.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "backend", rename_all = "lowercase", deny_unknown_fields)]
pub enum StorageConfig {
    Local {},
    S3(S3Config),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3Config {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub prefix: String,
    pub credentials_file: PathBuf,
    #[serde(default)]
    pub allow_http: bool,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}
fn default_timeout() -> u64 {
    30
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self::Local {}
    }
}

impl StorageConfig {
    pub fn validate(&self) -> Result<(), Error> {
        if let Self::S3(c) = self {
            c.validate()?;
        }
        Ok(())
    }
    pub fn backend(&self) -> &'static str {
        match self {
            Self::Local {} => "local",
            Self::S3(_) => "s3",
        }
    }
    pub fn fingerprint(&self) -> Result<crate::Digest, Error> {
        self.validate()?;
        let identity = match self {
            Self::Local {} => b"lomcp-storage/local/v1".to_vec(),
            Self::S3(c) => serde_json::to_vec(&(
                "lomcp-storage/s3/v1",
                c.endpoint.trim_end_matches('/'),
                &c.bucket,
                &c.region,
                &c.prefix,
            ))
            .map_err(|_| Error::StorageConfig)?,
        };
        Ok(crate::Digest::of(&identity))
    }
}
impl S3Config {
    fn validate(&self) -> Result<(), Error> {
        let url = url::Url::parse(&self.endpoint).map_err(|_| Error::StorageConfig)?;
        let ascii_word = |v: &str| {
            !v.is_empty()
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        };
        if !(url.scheme() == "https" || self.allow_http && url.scheme() == "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.path(), "" | "/")
            || self.endpoint.len() > 2048
            || !(3..=63).contains(&self.bucket.len())
            || !self
                .bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b))
            || !self.bucket.as_bytes()[0].is_ascii_alphanumeric()
            || !self.bucket.as_bytes()[self.bucket.len() - 1].is_ascii_alphanumeric()
            || self.bucket.contains("..")
            || self.bucket.contains(".-")
            || self.bucket.contains("-.")
            || self.bucket.parse::<std::net::Ipv4Addr>().is_ok()
            || self.region.len() > 64
            || !ascii_word(&self.region)
            || self.prefix.len() > 200
            || !self.prefix.split('/').all(ascii_word)
            || self.credentials_file.as_os_str().is_empty()
            || !(1..=120).contains(&self.timeout_secs)
        {
            return Err(Error::StorageConfig);
        }
        Ok(())
    }
}
