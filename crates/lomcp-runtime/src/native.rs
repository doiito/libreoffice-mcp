use crate::{ENGINE_REVISION, Error, MAX_OUTPUT_BYTES, wire};
use docx_template::{
    FillOptions, analyze_template, document, fill_template_values_with_llm, parse_values_json,
};
use lomcp_job_store::Operation;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{Semaphore, oneshot, watch},
};

#[derive(Clone)]
pub struct Cancellation(watch::Sender<bool>);
impl Default for Cancellation {
    fn default() -> Self {
        Self(watch::channel(false).0)
    }
}
impl Cancellation {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }
    pub async fn cancelled(&self) {
        let mut receiver = self.0.subscribe();
        while !*receiver.borrow_and_update() {
            if receiver.changed().await.is_err() {
                break;
            }
        }
    }
}
pub(crate) struct CancelOnDrop(pub(crate) Cancellation);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// No Debug implementation: values and document bytes are private.
pub struct WorkerRequest {
    operation: Operation,
    options: FillOptions,
    values_json: String,
    llm_values_json: Option<String>,
    input: Vec<u8>,
}
impl WorkerRequest {
    /// Public callers only have the ordinary user-value channel.
    pub fn new(
        operation: Operation,
        options: FillOptions,
        values_json: String,
        input: Vec<u8>,
    ) -> Self {
        Self {
            operation,
            options,
            values_json,
            llm_values_json: None,
            input,
        }
    }
    pub(crate) fn with_llm_values(mut self, llm_values_json: String) -> Self {
        self.llm_values_json = Some(llm_values_json);
        self
    }
}
pub struct WorkerResult {
    pub report: Value,
    pub bytes: Vec<u8>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestMeta {
    engine_revision: String,
    operation: Operation,
    options: FillOptions,
    values: Box<serde_json::value::RawValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    llm_values: Option<Box<serde_json::value::RawValue>>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponseMeta {
    engine_revision: String,
    report: Option<Value>,
    error_code: Option<String>,
}

#[derive(Clone)]
pub struct NativeSupervisor {
    binary: Arc<PathBuf>,
    slots: Arc<Semaphore>,
}
impl NativeSupervisor {
    /// `binary` is operator-controlled, normally current_exe(), never a tool argument.
    pub fn new(binary: PathBuf, concurrency: usize) -> Result<Self, Error> {
        if !binary.is_absolute() || !(1..=256).contains(&concurrency) {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            binary: Arc::new(binary),
            slots: Arc::new(Semaphore::new(concurrency)),
        })
    }
    pub fn available_slots(&self) -> usize {
        self.slots.available_permits()
    }
    pub async fn execute(
        &self,
        request: WorkerRequest,
        timeout: Duration,
        cancel: Cancellation,
    ) -> Result<WorkerResult, Error> {
        if request.input.len() > 50 * 1024 * 1024
            || request.values_json.len() > lomcp_job_store::MAX_JSON_BYTES
            || request
                .llm_values_json
                .as_ref()
                .is_some_and(|values| values.len() > 128 * 1024)
            || timeout.is_zero()
            || timeout > Duration::from_secs(1800)
        {
            return Err(Error::InvalidInput);
        }
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Capacity)?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let abandoned = Cancellation::default();
        let guard = CancelOnDrop(abandoned.clone());
        let binary = self.binary.clone();
        let (tx, rx) = oneshot::channel();
        // The owner task survives the calling future. An aborted caller cancels
        // this task through the drop guard; capacity is held until kill + wait.
        tokio::spawn(async move {
            let result = supervise(&binary, request, timeout, cancel, abandoned).await;
            drop(slot);
            let _ = tx.send(result);
        });
        let result = rx.await.map_err(|_| Error::WorkerCrashed)?;
        drop(guard);
        result
    }
}

async fn supervise(
    binary: &Path,
    request: WorkerRequest,
    timeout: Duration,
    cancel: Cancellation,
    abandoned: Cancellation,
) -> Result<WorkerResult, Error> {
    let mut child = Command::new(binary)
        .arg("__native-worker-v1")
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().ok_or(Error::Protocol)?;
    let mut output = child.stdout.take().ok_or(Error::Protocol)?;
    let transfer = async {
        let meta = RequestMeta {
            engine_revision: ENGINE_REVISION.into(),
            operation: request.operation,
            options: request.options,
            values: serde_json::value::RawValue::from_string(request.values_json)
                .map_err(|_| Error::InvalidInput)?,
            llm_values: request
                .llm_values_json
                .map(serde_json::value::RawValue::from_string)
                .transpose()
                .map_err(|_| Error::InvalidInput)?,
        };
        wire::write_async(&mut input, &meta, &request.input).await?;
        let (meta, bytes): (ResponseMeta, _) =
            wire::read_async(&mut output, MAX_OUTPUT_BYTES).await?;
        let status = child.wait().await?;
        if !status.success() {
            return Err(Error::WorkerCrashed);
        }
        if meta.engine_revision != ENGINE_REVISION {
            return Err(Error::Protocol);
        }
        if let Some(code) = meta.error_code {
            if meta.report.is_some() || !bytes.is_empty() {
                return Err(Error::Protocol);
            }
            return Err(Error::Engine(match code.as_str() {
                "INVALID_VALUE" => "INVALID_VALUE",
                "UNSUPPORTED_TEMPLATE" => "UNSUPPORTED_TEMPLATE",
                "UNSUPPORTED_DOCUMENT" => "UNSUPPORTED_DOCUMENT",
                "INVALID_CONFIG" => "INVALID_CONFIG",
                "INVALID_DOCUMENT" => "INVALID_DOCUMENT",
                "OUTPUT_LIMIT" => "OUTPUT_LIMIT",
                "DOCUMENT_CONFLICT" => "DOCUMENT_CONFLICT",
                _ => return Err(Error::Protocol),
            }));
        }
        Ok(WorkerResult {
            report: meta.report.ok_or(Error::Protocol)?,
            bytes,
        })
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        _ = abandoned.cancelled() => Err(Error::Cancelled),
        _ = tokio::time::sleep(timeout) => Err(Error::Timeout),
        result = transfer => result,
    };
    if result.is_err() {
        // kill() waits for the direct child to be reaped. The native engine
        // starts no descendants; LO has a different, sandbox-backed lifecycle.
        let _ = child.kill().await;
        child.wait().await?;
    }
    // Closing the lifeline only after wait prevents a successful worker from
    // being terminated while it is finishing its response.
    drop(input);
    result
}

/// Hidden entrypoint used by the same executable as the service. A watcher
/// exits immediately on parent-pipe closure, including parent SIGKILL. This
/// process has no DB, workspace path, ambient credentials or output files.
pub fn worker_main() -> Result<(), Error> {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, Rlimit, setrlimit};
        for (resource, bound) in [
            (Resource::Core, 0),
            (Resource::Nofile, 64),
            (Resource::Fsize, 0),
        ] {
            setrlimit(
                resource,
                Rlimit {
                    current: Some(bound),
                    maximum: Some(bound),
                },
            )
            .map_err(std::io::Error::from)?;
        }
        #[cfg(target_os = "linux")]
        setrlimit(
            Resource::As,
            Rlimit {
                current: Some(2 * 1024 * 1024 * 1024),
                maximum: Some(2 * 1024 * 1024 * 1024),
            },
        )
        .map_err(std::io::Error::from)?;
    }
    let (meta, input): (RequestMeta, _) = wire::read(&mut std::io::stdin(), 50 * 1024 * 1024)?;
    if meta.engine_revision != ENGINE_REVISION {
        return Err(Error::Protocol);
    }
    std::thread::Builder::new()
        .name("parent-lifeline".into())
        .spawn(|| {
            let mut byte = [0];
            let _ = std::io::stdin().read(&mut byte);
            std::process::exit(74);
        })?;
    let output = match meta.operation {
        Operation::Analyze => analyze_template(&input, &meta.options).and_then(|report| {
            serde_json::to_value(report)
                .map(|report| WorkerResult {
                    report,
                    bytes: vec![],
                })
                .map_err(|_| docx_template::Error::Invariant("report serialization".into()))
        }),
        Operation::Fill => parse_values_json(meta.values.get().as_bytes())
            .and_then(|values| {
                meta.llm_values
                    .as_ref()
                    .map_or_else(
                        || Ok(Default::default()),
                        |llm| parse_values_json(llm.get().as_bytes()),
                    )
                    .and_then(|llm| {
                        fill_template_values_with_llm(&input, &values, &llm, &meta.options)
                    })
            })
            .and_then(|output| {
                serde_json::to_value(output.report)
                    .map(|report| WorkerResult {
                        report,
                        bytes: output.bytes.unwrap_or_default(),
                    })
                    .map_err(|_| docx_template::Error::Invariant("report serialization".into()))
            }),
        Operation::Document => {
            let request = serde_json::from_str::<document::Request>(meta.values.get())
                .map_err(|_| docx_template::Error::Config("document request".into()));
            request.and_then(|request| match request {
                document::Request::Info {} => document::info(&input, &meta.options.limits)
                    .and_then(|info| {
                        serde_json::to_value(info)
                            .map(|report| WorkerResult {
                                report,
                                bytes: vec![],
                            })
                            .map_err(|_| {
                                docx_template::Error::Invariant("information serialization".into())
                            })
                    }),
                document::Request::ExtractText {} => {
                    document::extract(&input, &meta.options.limits).and_then(|extraction| {
                        serde_json::to_value(extraction.report)
                            .map(|report| WorkerResult {
                                report,
                                bytes: extraction.bytes,
                            })
                            .map_err(|_| {
                                docx_template::Error::Invariant("extraction serialization".into())
                            })
                    })
                }
                document::Request::Bookmarks {} => {
                    docx_template::bookmarks::inventory(&input, &meta.options.limits).and_then(
                        |inventory| {
                            serde_json::to_value(inventory.report)
                                .map(|report| WorkerResult {
                                    report,
                                    bytes: inventory.bytes,
                                })
                                .map_err(|_| {
                                    docx_template::Error::Invariant("bookmark serialization".into())
                                })
                        },
                    )
                }
                document::Request::EditBlocks {
                    expected_input_sha256,
                    edits,
                } => docx_template::document_blocks::edit(
                    &input,
                    &expected_input_sha256,
                    &edits,
                    &meta.options.limits,
                )
                .and_then(|output| {
                    serde_json::to_value(output.report)
                        .map(|report| WorkerResult {
                            report,
                            bytes: output.bytes,
                        })
                        .map_err(|_| {
                            docx_template::Error::Invariant("block edit serialization".into())
                        })
                }),
                document::Request::Edit {
                    expected_input_sha256,
                    edits,
                } => docx_template::document_edit::edit(
                    &input,
                    &expected_input_sha256,
                    &edits,
                    &meta.options.limits,
                )
                .and_then(|output| {
                    serde_json::to_value(output.report)
                        .map(|report| WorkerResult {
                            report,
                            bytes: output.bytes,
                        })
                        .map_err(|_| docx_template::Error::Invariant("edit serialization".into()))
                }),
                document::Request::Create { document, .. } => {
                    if !input.is_empty() {
                        return Err(docx_template::Error::Config(
                            "create requires an empty input".into(),
                        ));
                    }
                    docx_template::document_create::create(&document, &meta.options.limits)
                        .and_then(|output| {
                            serde_json::to_value(output.report)
                                .map(|report| WorkerResult {
                                    report,
                                    bytes: output.bytes,
                                })
                                .map_err(|_| {
                                    docx_template::Error::Invariant("creation serialization".into())
                                })
                        })
                }
                document::Request::Save {
                    expected_input_sha256,
                    ..
                }
                | document::Request::SaveAs {
                    expected_input_sha256,
                    ..
                } => docx_template::document_create::snapshot(
                    &input,
                    &expected_input_sha256,
                    &meta.options.limits,
                )
                .and_then(|output| {
                    serde_json::to_value(output.report)
                        .map(|report| WorkerResult {
                            report,
                            bytes: output.bytes,
                        })
                        .map_err(|_| {
                            docx_template::Error::Invariant("snapshot serialization".into())
                        })
                }),
            })
        }
    };
    let (report, bytes, code) = match output {
        Ok(output) if output.bytes.len() <= MAX_OUTPUT_BYTES => {
            (Some(output.report), output.bytes, None)
        }
        Ok(_) => (None, vec![], Some("OUTPUT_LIMIT")),
        Err(error) => (
            None,
            vec![],
            Some(match error {
                docx_template::Error::Value(_) => "INVALID_VALUE",
                docx_template::Error::Config(_) => "INVALID_CONFIG",
                docx_template::Error::Defects(_) => "UNSUPPORTED_TEMPLATE",
                docx_template::Error::Security {
                    code: "EXTRACTION_UNSUPPORTED" | "EDIT_UNSUPPORTED",
                    ..
                } => "UNSUPPORTED_DOCUMENT",
                docx_template::Error::Security {
                    code:
                        "EXTRACTION_LIMIT" | "DOCUMENT_INFO_LIMIT" | "BOOKMARK_LIMIT" | "OUTPUT_SIZE",
                    ..
                } => "OUTPUT_LIMIT",
                docx_template::Error::Security {
                    code: "DOCUMENT_CONFLICT" | "EDIT_CONFLICT",
                    ..
                } => "DOCUMENT_CONFLICT",
                _ => "INVALID_DOCUMENT",
            }),
        ),
    };
    wire::write(
        &mut std::io::stdout(),
        &ResponseMeta {
            engine_revision: ENGINE_REVISION.into(),
            report,
            error_code: code.map(str::to_owned),
        },
        &bytes,
    )
}
