//! Version-pinned official MCP SDK adapter.
mod guard;
mod lifecycle;
pub use lifecycle::{ServiceDiagnostic, ServiceError};
mod schema;
mod server;
pub use server::serve_stdio;
