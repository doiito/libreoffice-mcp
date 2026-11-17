//! Production suggestion primitives. Durable accounting and MCP admission live
//! above this layer; this crate never publishes documents or executes model text.
pub mod accounting;
pub mod context;
mod model;
pub mod plan;
mod policy;
pub mod provider;
pub mod receipt;
mod redact;
pub mod run;
mod strict;
pub use model::*;
pub use policy::{Policy, RiskPolicy};
pub use redact::Redactor;

pub use strict::parse as parse_output;

pub const COMPONENT_SOURCE_SHA256: &str = env!("LOMCP_SUGGEST_SOURCE_SHA256");
pub const COMPONENT_BUILD_SHA256: &str = env!("LOMCP_SUGGEST_BUILD_SHA256");
pub const COMPONENT_COMPILER_SHA256: &str = env!("LOMCP_SUGGEST_COMPILER_SHA256");
pub const COMPONENT_TARGET: &str = env!("LOMCP_SUGGEST_TARGET");
pub const COMPONENT_PROFILE: &str = env!("LOMCP_SUGGEST_PROFILE");

pub const COMPONENT_FLAGS_SHA256: &str = env!("LOMCP_SUGGEST_FLAGS_SHA256");
pub const COMPONENT_FEATURES_SHA256: &str = env!("LOMCP_SUGGEST_FEATURES_SHA256");
