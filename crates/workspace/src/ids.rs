use crate::Error;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::fmt;

macro_rules! id {
    ($name:ident, $label:literal, $valid:expr) => {
        #[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);
        impl $name {
            pub fn parse(value: impl Into<String>) -> Result<Self, Error> {
                let value = value.into();
                if ($valid)(&value) {
                    Ok(Self(value))
                } else {
                    Err(Error::InvalidId($label))
                }
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl TryFrom<String> for $name {
            type Error = Error;
            fn try_from(value: String) -> Result<Self, Error> {
                Self::parse(value)
            }
        }
        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id!(TenantId, "tenant ID", valid_tenant);

// Kept as a function so every character, including the first, is checked.
fn valid_tenant(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
        && s.as_bytes()[0].is_ascii_alphanumeric()
}

id!(Digest, "SHA-256 digest", |s: &str| s.len() == 64
    && s.bytes().all(
        |c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
    ));

impl Digest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(format!("{:x}", Sha256::digest(bytes)))
    }
}

id!(ArtifactId, "artifact ID", |s: &str| s
    .strip_prefix("out_")
    .is_some_and(|s| s.len() == 26
        && ulid::Ulid::from_string(s)
            .is_ok_and(|id| id.to_string() == s)));

id!(DocumentId, "document ID", |s: &str| s
    .strip_prefix("doc_")
    .is_some_and(|s| s.len() == 26
        && ulid::Ulid::from_string(s)
            .is_ok_and(|id| id.to_string() == s)));

id!(DocumentName, "document filename", |s: &str| {
    InboxName::parse(s).is_ok()
    && s.len()>5
    && s.to_ascii_lowercase().ends_with(".docx")
    && !s.chars().any(|c|matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}'|'\u{061c}'))
});
impl DocumentName {
    pub fn key(&self) -> String {
        self.0.to_ascii_lowercase()
    }
}

impl ArtifactId {
    pub(crate) fn generate() -> Self {
        Self(format!("out_{}", ulid::Ulid::generate()))
    }
}

id!(InboxName, "inbox filename", |s: &str| !s.is_empty()
    && s.len() <= 240
    && s != "."
    && s != ".."
    && !s.ends_with(['.', ' '])
    && !s
        .chars()
        .any(|c| c.is_control() || "/\\:<>\"|?*".contains(c))
    && !is_device_name(s));

fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && (b'1'..=b'9').contains(&stem.as_bytes()[3]))
}
