use crate::{Limits, TemplateValue, ValueKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid ZIP: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("package rejected [{code}]: {message}")]
    Security { code: &'static str, message: String },
    #[error("invalid XML in {part}: {message}")]
    Xml { part: String, message: String },
    #[error("template has unsupported structures: {0:?}")]
    Defects(Vec<Defect>),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("invalid value: {0}")]
    Value(String),
    #[error("fidelity invariant violated: {0}")]
    Invariant(String),
}

pub(crate) fn reject(code: &'static str, message: impl Into<String>) -> Error {
    Error::Security {
        code,
        message: message.into(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FillOptions {
    pub open_delimiter: String,
    pub close_delimiter: String,
    pub default_values: BTreeMap<String, TemplateValue>,
    pub locale: Option<String>,
    pub dry_run: bool,
    pub limits: Limits,
}

impl Default for FillOptions {
    fn default() -> Self {
        Self {
            open_delimiter: "{{".into(),
            close_delimiter: "}}".into(),
            default_values: BTreeMap::new(),
            locale: None,
            dry_run: false,
            limits: Limits::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefectKind {
    CrossContainer,
    UnacceptedRevision,
    NestedSdt,
    UnsupportedSdt,
    DataBinding,
    Omml,
    AlternateContent,
    StrictOoxml,
    InterleavedMarker,
    UnsupportedBlock,
    UnclosedTag,
    InvalidTag,
    UnsupportedFormat,
    UnsupportedTextStructure,
    ConflictingTags,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Defect {
    pub kind: DefectKind,
    pub tag: Option<String>,
    pub part: String,
    pub paragraph_index: usize,
    pub reason: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub code: String,
    pub part: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagOccurrence {
    pub name: String,
    pub format: Option<String>,
    pub part: String,
    pub paragraph_index: usize,
    /// UTF-8 byte range within the decoded, joined paragraph text.
    pub span: (usize, usize),
    pub context_before: String,
    pub context_after: String,
    #[serde(default)]
    pub kind: TagKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdt: Option<SdtMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<crate::blocks::BlockDescriptor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagKind {
    #[default]
    Variable,
    Sdt,
    EachBlock,
    IfBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SdtKind {
    PlainText,
    Date,
    Dropdown,
    Combobox,
    Checkbox,
    Picture,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdtChoice {
    pub value: String,
    pub display: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdtMeta {
    pub kind: SdtKind,
    pub format: Option<String>,
    pub locale: Option<String>,
    pub choices: Vec<SdtChoice>,
    pub multiline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<crate::images::PictureMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub schema_version: u16,
    pub template_sha256: String,
    pub tags: Vec<TagOccurrence>,
    pub defects: Vec<Defect>,
    pub warnings: Vec<Warning>,
    pub unknown_parts: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    User,
    Default,
    Llm,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagFill {
    pub tag: String,
    pub part: String,
    pub paragraph_index: usize,
    pub provenance: Provenance,
    pub value_sha256: String,
    #[serde(default)]
    pub kind: TagKind,
    #[serde(default)]
    pub value_kind: ValueKind,
    #[serde(default)]
    pub rendered_sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block_path: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<crate::images::ImageAudit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnfilledTag {
    pub tag: String,
    pub part: String,
    pub paragraph_index: usize,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block_path: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartDigest {
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    pub part: String,
    /// Original part byte range. Only a complete touched text element is replaced.
    pub original_range: (usize, usize),
    pub before_sha256: String,
    pub after_sha256: String,
    pub replacement_bytes: usize,
    #[serde(default)]
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    #[default]
    Text,
    SdtText,
    SdtState,
    CheckboxFont,
    ParagraphSplit,
    BlockExpansion,
    DocumentBlockEdit,
    Image,
    ImagePackageAppend,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FillReport {
    pub schema_version: u16,
    pub template_sha256: String,
    pub dry_run: bool,
    pub filled: Vec<TagFill>,
    pub unfilled: Vec<UnfilledTag>,
    pub defects: Vec<Defect>,
    pub warnings: Vec<Warning>,
    pub readonly_parts_digest: BTreeMap<String, String>,
    pub parts_digest: BTreeMap<String, PartDigest>,
    pub conditional_parts_changed: Vec<String>,
    pub changes: Vec<Change>,
    pub provenance_summary: BTreeMap<Provenance, usize>,
    pub prompt_version: Option<String>,
    pub job_id: Option<String>,
    pub elapsed_ms: u128,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<crate::blocks::BlockFill>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_package_changes: Vec<crate::images::ImagePackageChange>,
}

pub struct FillOutput {
    pub bytes: Option<Vec<u8>>,
    pub report: FillReport,
}
