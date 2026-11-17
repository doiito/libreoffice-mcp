use lomcp_runtime::{Error as RuntimeError, ShutdownFailure};
use rmcp::service::QuitReason;
use serde::Serialize;
use std::{fmt, io};

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Startup,
    Tenant,
    Initialize,
    Serving,
    Input,
    Shutdown,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub struct FailureTag {
    phase: Stage,
    code: &'static str,
}

/// Display and serialized diagnostics never contain an SDK/panic/IO message.
pub struct ServiceError {
    primary: FailureTag,
    earlier: Vec<FailureTag>,
    runtime: Option<Box<RuntimeError>>,
}
#[derive(Serialize)]
pub struct ServiceDiagnostic<'a> {
    phase: Stage,
    #[serde(skip_serializing_if = "Option::is_none")]
    store_startup: Option<StoreStartupDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shutdown: Option<&'a ShutdownFailure>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    earlier: Vec<FailureTag>,
}
#[derive(Clone, Copy, Debug, Serialize)]
struct StoreStartupDiagnostic {
    stage: &'static str,
    category: &'static str,
}
impl ServiceError {
    pub(crate) fn new(phase: Stage, code: &'static str) -> Self {
        Self {
            primary: FailureTag { phase, code },
            earlier: Vec::new(),
            runtime: None,
        }
    }
    pub(crate) fn runtime(phase: Stage, error: RuntimeError) -> Self {
        Self {
            primary: FailureTag {
                phase,
                code: error.service_code(),
            },
            earlier: Vec::new(),
            runtime: Some(Box::new(error)),
        }
    }
    pub(crate) fn with_earlier(mut self, earlier: Option<Self>) -> Self {
        if let Some(earlier) = earlier {
            self.earlier.push(earlier.primary);
            self.earlier.extend(earlier.earlier);
        }
        self
    }
    pub fn code(&self) -> &'static str {
        self.primary.code
    }
    pub fn diagnostic(&self) -> ServiceDiagnostic<'_> {
        ServiceDiagnostic {
            phase: self.primary.phase,
            store_startup: self
                .runtime
                .as_ref()
                .and_then(|error| error.store_startup_diagnostic())
                .map(|(stage, category)| StoreStartupDiagnostic { stage, category }),
            shutdown: self
                .runtime
                .as_ref()
                .and_then(|error| error.shutdown_failure()),
            earlier: self.earlier.clone(),
        }
    }
}
impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl fmt::Debug for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceError")
            .field("primary", &self.primary)
            .field("earlier", &self.earlier)
            .field(
                "shutdown",
                &self
                    .runtime
                    .as_ref()
                    .and_then(|error| error.shutdown_failure()),
            )
            .finish()
    }
}
impl std::error::Error for ServiceError {}

pub(crate) async fn drain(
    waiting: impl std::future::Future<Output = Result<QuitReason, tokio::task::JoinError>>,
    timeout: std::time::Duration,
) -> Result<(), ServiceError> {
    match tokio::time::timeout(timeout, waiting).await {
        Ok(result) => completion(result),
        Err(_) => Err(ServiceError::new(Stage::Serving, "MCP_DRAIN_TIMEOUT")),
    }
}

pub(crate) fn completion(
    result: Result<QuitReason, tokio::task::JoinError>,
) -> Result<(), ServiceError> {
    match result {
        Ok(QuitReason::Closed | QuitReason::Cancelled) => Ok(()),
        Ok(QuitReason::JoinError(error)) | Err(error) => Err(ServiceError::new(
            Stage::Serving,
            if error.is_panic() {
                "MCP_TASK_PANICKED"
            } else {
                "MCP_TASK_CANCELLED"
            },
        )),
        Ok(_) => Err(ServiceError::new(Stage::Serving, "MCP_TERMINATION_UNKNOWN")),
    }
}
pub(crate) fn input(
    result: Result<io::Result<()>, tokio::task::JoinError>,
) -> Option<ServiceError> {
    let code = match result {
        Ok(Ok(())) => return None,
        Err(error) if error.is_cancelled() => return None, // caller's explicit abort
        Err(_) => "MCP_INPUT_TASK_PANICKED",
        Ok(Err(error)) if error.kind() == io::ErrorKind::InvalidData => "INVALID_MCP_FRAME",
        Ok(Err(_)) => "MCP_INPUT_IO_FAILED",
    };
    Some(ServiceError::new(Stage::Input, code))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn protocol_drain_is_bounded_and_does_not_report_success() {
        let started = std::time::Instant::now();
        let error = drain(std::future::pending(), std::time::Duration::from_millis(20))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "MCP_DRAIN_TIMEOUT");
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        drain(
            async { Ok(QuitReason::Closed) },
            std::time::Duration::from_secs(1),
        )
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn sdk_inner_join_failure_and_outer_task_failure_are_not_success() {
        let error = tokio::spawn(async {
            panic!("synthetic-private-panic-payload");
        })
        .await
        .unwrap_err();
        let failure = completion(Ok(QuitReason::JoinError(error))).unwrap_err();
        assert_eq!(failure.code(), "MCP_TASK_PANICKED");
        let json = serde_json::to_string(&failure.diagnostic()).unwrap();
        assert!(!json.contains("synthetic-private"));
        assert!(!failure.to_string().contains("synthetic-private"));
        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        let failure = completion(Err(task.await.unwrap_err())).unwrap_err();
        assert_eq!(failure.code(), "MCP_TASK_CANCELLED");
        completion(Ok(QuitReason::Closed)).unwrap();
        completion(Ok(QuitReason::Cancelled)).unwrap();
    }
    #[tokio::test]
    async fn input_errors_are_classified_without_private_io_detail() {
        let io = io::Error::new(
            io::ErrorKind::PermissionDenied,
            "/private/secret-document-path",
        );
        let failure = input(Ok(Err(io))).unwrap();
        assert_eq!(failure.code(), "MCP_INPUT_IO_FAILED");
        let encoded = serde_json::to_string(&failure.diagnostic()).unwrap();
        assert!(!encoded.contains("secret-document"));
        let forwarded =
            crate::guard::forward(b"{\"truncated\":1}".as_slice(), &mut Vec::new()).await;
        let failure = input(Ok(forwarded)).unwrap();
        assert_eq!(failure.code(), "INVALID_MCP_FRAME");
        let task = tokio::spawn(std::future::pending::<io::Result<()>>());
        task.abort();
        assert!(input(task.await).is_none());
    }
    #[test]
    fn cleanup_failure_retains_original_protocol_failure() {
        let earlier = ServiceError::new(Stage::Initialize, "MCP_INITIALIZATION_FAILED");
        let error = ServiceError::runtime(Stage::Shutdown, RuntimeError::Timeout)
            .with_earlier(Some(earlier));
        let value = serde_json::to_value(error.diagnostic()).unwrap();
        assert_eq!(error.code(), "SHUTDOWN_TIMEOUT");
        assert_eq!(value["phase"], "shutdown");
        assert_eq!(value["earlier"][0]["phase"], "initialize");
        assert_eq!(value["earlier"][0]["code"], "MCP_INITIALIZATION_FAILED");
        let error = ServiceError::runtime(
            Stage::Startup,
            RuntimeError::Io(io::Error::other("synthetic-private-startup-detail")),
        );
        assert!(!format!("{error:?}").contains("synthetic-private"));
    }
}
