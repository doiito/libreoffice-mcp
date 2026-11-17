use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_TAGS: usize = 500;
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024;
pub const MAX_VALUE_BYTES: usize = MAX_RESPONSE_BYTES;
pub const MAX_BATCHES: usize = 64;
pub const POLICY_REVISION: &str = "lomcp-suggestions/policy-v1";
pub const REDACTION_REVISION: &str = "lomcp-suggestions/redaction-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Error {
    #[error("INVALID_SUGGESTION_INPUT")]
    InvalidInput,
    #[error("INVALID_SUGGESTION_POLICY")]
    InvalidPolicy,
    #[error("TEMPLATE_NOT_ELIGIBLE")]
    Template,
    #[error("SUGGESTION_BUDGET_EXHAUSTED")]
    Budget,
    #[error("INVALID_MODEL_OUTPUT")]
    ModelOutput,
    #[error("UNAVAILABLE_PROVIDER")]
    Provider,
    #[error("SUGGESTION_ACCOUNTING_UNAVAILABLE")]
    Accounting,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Occurrence {
    pub part: String,
    pub paragraph_1based: usize,
    pub before: String,
    pub after: String,
    pub style: Option<String>,
    pub section: Option<String>,
    pub sibling_tags: Vec<String>,
    pub sibling_tags_truncated: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagContext {
    pub tag: String,
    pub priority: Priority,
    pub title: Option<String>,
    pub occurrences: Vec<Occurrence>,
    pub automatic_text_eligible: bool,
}
/// Private data: deliberately no Debug implementation.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    pub opt_in: bool,
    pub tag_whitelist: BTreeSet<String>,
    pub hints: String,
    pub priorities: BTreeMap<String, Priority>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    Explicit,
    ContextHit,
    Assumed,
    Uncertain,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    pub tag: String,
    pub value: Option<String>,
    pub evidence: Option<String>,
    pub grade: Grade,
    pub high_risk: bool,
    pub confirmation_required: bool,
    pub automatic_eligible: bool,
    pub reason: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelOutput {
    pub values: BTreeMap<String, String>,
    #[serde(default)]
    pub evidence: BTreeMap<String, String>,
    #[serde(default)]
    pub uncertain: Vec<String>,
}
pub(crate) fn valid_text(text: &str, max: usize) -> bool {
    text.len()<=max && text.chars().all(|c|matches!(c,'\t'|'\n'|'\r'|'\u{20}'..='\u{d7ff}'|'\u{e000}'..='\u{fffd}'|'\u{10000}'..='\u{10ffff}'))
}
