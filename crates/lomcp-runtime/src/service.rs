use crate::io::{IoExecutor, IoOperation, OwnedSubmission};
use crate::lifecycle::{Phase, Role, TaskPhase, TrackedTask};
use crate::{
    Cancellation, ENGINE_REVISION, Error, MAX_OUTPUT_BYTES, NativeSupervisor, WorkerRequest,
};
use crate::{ShutdownFailure, ShutdownReason, ShutdownWait};
use docx_template::{FillOptions, document};
use lomcp_config::Config;
use lomcp_job_store::{
    CanonicalJson, Enqueued, FailureCode, JobId, JobStore, Lease, Operation, PrivateAuditPolicy,
    PrivateSuggestionRequest, Stage, StorePolicy, SuggestionBudgetPolicy, SuggestionFillDecision,
    SuggestionFillMode, SuggestionFillRequest, SuggestionPolicyIdentity, SystemClock,
};
use lomcp_suggest::{
    Input, Policy,
    plan::{Limits as SuggestionLimits, PromptAsset},
    provider::{HttpProvider, Provider},
};
use lomcp_workspace::{Digest, InboxName, IoBudget, TenantId, Workspace};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{Mutex, Notify};

const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

pub struct NativeSubmission {
    pub tenant: TenantId,
    pub operation: Operation,
    pub template: String,
    pub options: FillOptions,
    pub values_json: String,
    pub idempotency_key: Option<String>,
    pub timeout: Duration,
}

/// Trusted embedding request for adopting values from a completed preview.
/// It is intentionally not an MCP wire type and has no Debug implementation.
pub struct SuggestedFillSubmission {
    pub submission: NativeSubmission,
    pub preview_job: JobId,
    pub mode: SuggestionFillMode,
    pub decisions: Vec<SuggestionFillDecision>,
    pub policy: Arc<Policy>,
    pub audit: PrivateAuditPolicy,
}

/// Untrusted fields accepted at the Runtime boundary. Operator policy, model,
/// prompt, budgets, audit retention and timeout are deliberately absent.
pub struct SuggestionPreviewSubmission {
    pub tenant: TenantId,
    pub template: String,
    pub options: FillOptions,
    pub input: Input,
    pub idempotency_key: Option<String>,
}

pub struct SuggestionGenerateSubmission {
    pub submission: NativeSubmission,
    pub preview_job: JobId,
    pub mode: SuggestionFillMode,
    pub decisions: Vec<SuggestionFillDecision>,
}

#[derive(Clone)]
struct SuggestionSettings {
    limits: SuggestionLimits,
    asset: PromptAsset,
    policy: Arc<Policy>,
    budget: SuggestionBudgetPolicy,
    audit: PrivateAuditPolicy,
    timeout: Duration,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    options: FillOptions,
    values: Box<serde_json::value::RawValue>,
}

struct Shared {
    workspace: Arc<Workspace>,
    io: Arc<IoExecutor>,
    suggestion_slots: Arc<tokio::sync::Semaphore>,
    suggestion_provider: Option<Arc<dyn Provider>>,
    suggestion_settings: Option<SuggestionSettings>,
    store: Arc<JobStore>,
    supervisor: NativeSupervisor,
    shutdown: Cancellation,
    notify: Notify,
    max_upload: usize,
    policy_revision: Digest,
    maintenance_timeout: Duration,
    shutdown_timeout: Duration,
    gc_cursor: std::sync::Mutex<Option<lomcp_workspace::ArtifactId>>,
}
pub struct Runtime {
    shared: Arc<Shared>,
    tasks: Mutex<Vec<TrackedTask>>,
    closed: std::sync::Mutex<Option<Result<(), ShutdownFailure>>>,
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.shared
            .store
            .begin_shutdown_deadline(std::time::Instant::now() + self.shared.shutdown_timeout);
        self.shared.io.seal();
        self.shared.shutdown.cancel();
        self.shared.workspace.cancel_io();
    }
}
impl Runtime {
    pub fn open(config: &Config, binary: PathBuf) -> Result<Self, Error> {
        Self::open_with_provider_env(config, binary, |name| std::env::var(name).ok())
    }

    fn open_with_provider_env(
        config: &Config,
        binary: PathBuf,
        provider_env: impl FnOnce(&str) -> Option<String>,
    ) -> Result<Self, Error> {
        config.validate().map_err(|_| Error::InvalidInput)?;
        // Resolve the separate operator secret before mutating the workspace.
        // The store reloads it at connection time under the same no-follow,
        // owner-only boundary; neither failure path falls back to SQLite.
        if let Some(database) = config.database.external() {
            database
                .load_credentials()
                .map_err(|_| Error::InvalidInput)?;
        }
        let suggestion_provider = if config.llm.enabled {
            let provider = config.llm.provider.clone().ok_or(Error::InvalidInput)?;
            Some(Arc::new(
                HttpProvider::new(provider, provider_env).map_err(|_| Error::InvalidInput)?,
            ) as Arc<dyn Provider>)
        } else {
            None
        };
        let suggestion_settings = if config.llm.enabled {
            Some(SuggestionSettings {
                limits: SuggestionLimits {
                    context_budget_tokens: config.llm.context_budget_tokens,
                    batch_tags: config.llm.batch_tags_per_request as usize,
                    output_reserve_tokens: config.llm.output_reserve_tokens,
                    max_job_tokens: config.llm.max_job_tokens,
                },
                asset: PromptAsset::load(&config.llm.prompt_version)
                    .map_err(|_| Error::InvalidInput)?,
                policy: Arc::new(
                    Policy::new(&config.llm.high_risk_patterns, config.llm.allow_assumed)
                        .map_err(|_| Error::InvalidInput)?,
                ),
                budget: SuggestionBudgetPolicy {
                    max_job_tokens: config.llm.max_job_tokens,
                    daily_tokens: config.llm.daily_token_budget,
                    max_retained_calls_global: config.llm.max_retained_calls_global,
                    max_retained_calls_per_tenant: config.llm.max_retained_calls_per_tenant,
                },
                audit: PrivateAuditPolicy {
                    retention_days: config.llm.audit_retention_days,
                    global_bytes: config.llm.audit_global_mb * 1024 * 1024,
                    tenant_bytes: config.llm.audit_tenant_mb * 1024 * 1024,
                    job_bytes: config.llm.audit_job_mb * 1024 * 1024,
                    global_rows: config.llm.audit_global_rows,
                    tenant_rows: config.llm.audit_tenant_rows,
                },
                timeout: Duration::from_secs(config.llm.request_timeout_secs),
            })
        } else {
            None
        };
        let startup = IoBudget::new(Duration::from_secs(config.server.startup_timeout_secs));
        let workspace = Arc::new(Workspace::open_with_storage(
            &config.workspace.root,
            &config.storage,
        )?);
        let policy = StorePolicy {
            artifact_ttl_ms: i64::from(config.workspace.artifact_retention_days) * 86_400_000,
            ..Default::default()
        };
        let store = Arc::new(JobStore::open_with_database_and_budget(
            workspace.clone(),
            policy,
            Arc::new(SystemClock),
            &config.database,
            &startup,
        )?);
        let options = FillOptions::default();
        let mut revision = serde_json::to_vec(&options).map_err(|_| Error::InvalidInput)?;
        revision.extend_from_slice(b"lomcp-runtime-policy/v1");
        revision.extend_from_slice(&(config.workspace.max_upload_mb as u64).to_be_bytes());
        let shared = Arc::new(Shared {
            io: Arc::new(IoExecutor::new(store.clone())?),
            suggestion_slots: Arc::new(tokio::sync::Semaphore::new(config.server.max_concurrency)),
            suggestion_provider,
            suggestion_settings,
            workspace,
            store,
            supervisor: NativeSupervisor::new(binary, config.server.max_concurrency)?,
            shutdown: Cancellation::default(),
            notify: Notify::new(),
            max_upload: config.workspace.max_upload_mb * 1024 * 1024,
            policy_revision: Digest::of(&revision),
            maintenance_timeout: Duration::from_secs(config.server.maintenance_timeout_secs),
            shutdown_timeout: Duration::from_secs(config.server.shutdown_timeout_secs),
            gc_cursor: std::sync::Mutex::new(None),
        });
        let mut tasks = Vec::new();
        for _ in 0..config.server.max_concurrency {
            let phase = TaskPhase::new();
            tasks.push(TrackedTask::spawn(
                Role::Worker,
                phase.clone(),
                worker_loop(shared.clone(), phase),
            ));
        }
        let phase = TaskPhase::new();
        tasks.push(TrackedTask::spawn(
            Role::Maintenance,
            phase.clone(),
            maintenance(shared.clone(), phase),
        ));
        Ok(Self {
            shared,
            tasks: Mutex::new(tasks),
            closed: std::sync::Mutex::new(None),
        })
    }
    pub fn store(&self) -> Arc<JobStore> {
        self.shared.store.clone()
    }
    pub fn workspace(&self) -> Arc<Workspace> {
        self.shared.workspace.clone()
    }
    /// True only when the operator enabled a validated Provider and Runtime
    /// resolved its secret. MCP capability remains independently gated.
    pub fn suggestions_configured(&self) -> bool {
        self.shared.suggestion_provider.is_some()
    }
    /// Trusted embedding seam; callers still provide a durable lease, plan,
    /// policy, budgets and audit policy to `preview_suggestions`.
    pub fn configured_suggestion_provider(&self) -> Option<Arc<dyn Provider>> {
        self.shared.suggestion_provider.clone()
    }
    /// Advisory operator observation; never waits for IO or grants job authority.
    pub fn io_snapshot(&self) -> Option<crate::IoSnapshot> {
        self.shared.io.snapshot()
    }
    /// Trusted embedding seam; MCP admission remains disabled.
    pub async fn preview_suggestions(
        &self,
        execution: crate::SuggestionExecution,
    ) -> Result<crate::SuggestionPreview, Error> {
        crate::suggestions::execute(
            self.shared.io.clone(),
            self.shared.store.clone(),
            self.shared.suggestion_slots.clone(),
            self.shared.shutdown.clone(),
            execution,
        )
        .await
    }
    pub async fn blocking<T: Send + 'static>(
        &self,
        operation: IoOperation,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Error> {
        tokio::select! {
            biased;
            _ = self.shared.shutdown.cancelled() => Err(Error::ShuttingDown),
            result = self.shared.io.external(operation, work) => result,
        }
    }
    pub fn policy_revision(&self) -> &str {
        self.shared.policy_revision.as_str()
    }
    /// Resource lookup of default-policy tags, never an implicit new analysis.
    pub async fn analysis(
        &self,
        tenant: TenantId,
        input: Digest,
    ) -> Result<Option<serde_json::Value>, Error> {
        let shared = self.shared.clone();
        self.blocking(IoOperation::Metadata, move || {
            let body = CanonicalJson::parse(
                &serde_json::to_string(&Body {
                    options: FillOptions::default(),
                    values: serde_json::value::RawValue::from_string("{}".into())
                        .map_err(|_| Error::InvalidInput)?,
                })
                .map_err(|_| Error::InvalidInput)?,
            )?;
            let context = CanonicalJson::parse(
                &json!({"schema":"native/v2", "policy_revision":shared.policy_revision.as_str()})
                    .to_string(),
            )?;
            let result = shared.store.lookup_analysis(
                &tenant,
                &input,
                &Digest::parse(ENGINE_REVISION)?,
                &context,
                &body,
            )?;
            result
                .map(|r| {
                    serde_json::from_str::<serde_json::Value>(r.as_str())
                        .map(|mut r| r["analysis"].take())
                        .map_err(|_| Error::Protocol)
                })
                .transpose()
        })
        .await?
    }
    fn closed_result(&self) -> Option<Result<(), Error>> {
        self.closed
            .lock()
            .ok()?
            .as_ref()
            .map(|result| result.clone().map_err(Error::Shutdown))
    }
    fn record_failure(&self, mut failure: ShutdownFailure) -> Error {
        failure.io = self.shared.io.snapshot().map(Box::new);
        if let Ok(mut closed) = self.closed.lock() {
            *closed = Some(Err(failure.clone()));
        }
        Error::Shutdown(failure)
    }
    pub async fn close(&self) -> Result<(), Error> {
        if let Some(result) = self.closed_result() {
            return result;
        }
        let started = std::time::Instant::now();
        let deadline = tokio::time::Instant::now() + self.shared.shutdown_timeout;
        self.shared
            .store
            .begin_shutdown_deadline(deadline.into_std());
        self.shared.io.seal();
        self.shared.shutdown.cancel();
        self.shared.workspace.cancel_io();
        let mut tasks = match tokio::time::timeout_at(deadline, self.tasks.lock()).await {
            Ok(tasks) => tasks,
            Err(_) => {
                return Err(self.record_failure(ShutdownFailure::snapshot(
                    ShutdownReason::Deadline,
                    ShutdownWait::Lock,
                    started,
                    None,
                )));
            }
        };
        if let Some(result) = self.closed_result() {
            return result;
        }
        let mut failure = None;
        while let Some(task) = tasks.first_mut() {
            let waiting_for = task.role.waiting_for();
            match tokio::time::timeout_at(deadline, &mut task.handle).await {
                Ok(Ok(())) => {
                    tasks.remove(0);
                }
                Ok(Err(_)) => {
                    failure.get_or_insert_with(|| {
                        ShutdownFailure::snapshot(
                            ShutdownReason::TaskFailed,
                            waiting_for,
                            started,
                            Some(&tasks),
                        )
                    });
                    tasks.remove(0);
                }
                Err(_) => {
                    let failure = ShutdownFailure::snapshot(
                        ShutdownReason::Deadline,
                        waiting_for,
                        started,
                        Some(&tasks),
                    );
                    for task in tasks.iter() {
                        task.handle.abort();
                    }
                    return Err(self.record_failure(failure));
                }
            }
        }
        match tokio::time::timeout_at(deadline, self.shared.io.finish()).await {
            Ok(Ok(())) => (),
            Ok(Err(_)) => {
                failure.get_or_insert_with(|| {
                    ShutdownFailure::snapshot(
                        ShutdownReason::MetadataFailed,
                        ShutdownWait::Metadata,
                        started,
                        Some(&tasks),
                    )
                });
            }
            Err(_) => {
                return Err(self.record_failure(ShutdownFailure::snapshot(
                    ShutdownReason::Deadline,
                    ShutdownWait::Metadata,
                    started,
                    Some(&tasks),
                )));
            }
        }
        if let Some(failure) = failure {
            return Err(self.record_failure(failure));
        }
        // A concurrent closer may already have observed a lock deadline.
        let mut closed = self.closed.lock().map_err(|_| Error::WorkerCrashed)?;
        if let Some(Err(failure)) = closed.as_ref() {
            return Err(Error::Shutdown(failure.clone()));
        }
        *closed = Some(Ok(()));
        Ok(())
    }
    pub async fn submit(&self, request: NativeSubmission) -> Result<Enqueued, Error> {
        self.submit_cancellable(request, Cancellation::default())
            .await
    }
    pub async fn submit_cancellable(
        &self,
        request: NativeSubmission,
        cancel: Cancellation,
    ) -> Result<Enqueued, Error> {
        self.submit_owned_cancellable(request, cancel)
            .await
            .map(OwnedSubmission::accept)
    }
    pub async fn submit_owned_cancellable(
        &self,
        request: NativeSubmission,
        cancel: Cancellation,
    ) -> Result<OwnedSubmission, Error> {
        self.submit_owned_inner(request, cancel, None).await
    }
    pub async fn submit_suggested_fill(
        &self,
        request: SuggestedFillSubmission,
    ) -> Result<Enqueued, Error> {
        self.submit_suggested_fill_cancellable(request, Cancellation::default())
            .await
    }
    pub async fn submit_suggested_fill_cancellable(
        &self,
        request: SuggestedFillSubmission,
        cancel: Cancellation,
    ) -> Result<Enqueued, Error> {
        if request.submission.operation != Operation::Fill {
            return Err(Error::InvalidInput);
        }
        request.audit.validate()?;
        let authorization = SuggestionFillRequest::new(
            request.preview_job,
            request.mode,
            SuggestionPolicyIdentity::new(
                lomcp_suggest::POLICY_REVISION,
                Digest::parse(request.policy.identity_digest())?,
                Digest::parse(lomcp_suggest::COMPONENT_BUILD_SHA256)?,
            )?,
            request.decisions,
        )?;
        self.submit_owned_inner(
            request.submission,
            cancel,
            Some((authorization, request.audit)),
        )
        .await
        .map(OwnedSubmission::accept)
    }

    pub async fn submit_suggestion_preview(
        &self,
        request: SuggestionPreviewSubmission,
    ) -> Result<Enqueued, Error> {
        self.submit_suggestion_preview_cancellable(request, Cancellation::default())
            .await
    }

    pub async fn submit_suggestion_preview_cancellable(
        &self,
        request: SuggestionPreviewSubmission,
        cancel: Cancellation,
    ) -> Result<Enqueued, Error> {
        self.submit_suggestion_preview_owned_cancellable(request, cancel)
            .await
            .map(OwnedSubmission::accept)
    }

    pub async fn submit_suggestion_preview_owned_cancellable(
        &self,
        request: SuggestionPreviewSubmission,
        cancel: Cancellation,
    ) -> Result<OwnedSubmission, Error> {
        let guard = crate::native::CancelOnDrop(cancel.clone());
        if self.shared.shutdown.is_cancelled() {
            return Err(Error::ShuttingDown);
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let settings = self
            .shared
            .suggestion_settings
            .clone()
            .ok_or(Error::InvalidInput)?;
        if self.shared.suggestion_provider.is_none() || !request.input.opt_in {
            return Err(Error::InvalidInput);
        }
        let limits =
            serde_json::to_vec(&request.options.limits).map_err(|_| Error::InvalidInput)?;
        if limits
            != serde_json::to_vec(&docx_template::Limits::default())
                .map_err(|_| Error::InvalidInput)?
            || request.options.dry_run
            || !request.options.default_values.is_empty()
        {
            return Err(Error::InvalidInput);
        }
        let private_json = serde_json::to_vec(&json!({
            "schema":"suggestion-preview-request/v1",
            "input":request.input,
            "options":request.options,
        }))
        .map_err(|_| Error::InvalidInput)?;
        let private = PrivateSuggestionRequest::from_semantic_json(&private_json)?;
        let private_digest = private.request_digest().clone();
        let ticket = self.shared.io.reserve_cancellation()?;
        let shared = self.shared.clone();
        let enqueued = self
            .blocking(IoOperation::Admission, move || {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let source = resolve_source(&shared, &request.tenant, &request.template, false)?;
                let context = CanonicalJson::parse(
                    &json!({
                        "schema":"suggestion-preview/v1",
                        "prompt_version":settings.asset.version,
                        "prompt_sha256":settings.asset.sha256,
                        "policy_revision":lomcp_suggest::POLICY_REVISION,
                        "policy_sha256":settings.policy.identity_digest(),
                        "component_sha256":lomcp_suggest::COMPONENT_BUILD_SHA256,
                    })
                    .to_string(),
                )?;
                let body = CanonicalJson::parse(
                    &json!({"private_request_sha256":private_digest.as_str()}).to_string(),
                )?;
                let submission = lomcp_job_store::Submission {
                    tenant: request.tenant.clone(),
                    operation: Operation::Fill,
                    input_digest: Digest::of(request.template.as_bytes()),
                    engine_revision: Digest::parse(ENGINE_REVISION)?,
                    context,
                    body,
                    idempotency_key: request.idempotency_key,
                    reserve_bytes: 0,
                    timeout_ms: settings.timeout.as_millis() as i64,
                };
                let result = shared.store.enqueue_suggestion_preview(
                    submission,
                    lomcp_job_store::NativeAdmission {
                        source,
                        target: None,
                    },
                    private,
                    settings.audit,
                )?;
                let owned = OwnedSubmission::new(result, ticket, request.tenant);
                if cancel.is_cancelled() {
                    drop(owned);
                    return Err(Error::Cancelled);
                }
                Ok::<_, Error>(owned)
            })
            .await??;
        self.shared.notify.notify_waiters();
        drop(guard);
        Ok(enqueued)
    }

    pub async fn submit_suggestion_generate_owned_cancellable(
        &self,
        request: SuggestionGenerateSubmission,
        cancel: Cancellation,
    ) -> Result<OwnedSubmission, Error> {
        let settings = self
            .shared
            .suggestion_settings
            .clone()
            .ok_or(Error::InvalidInput)?;
        if self.shared.suggestion_provider.is_none() {
            return Err(Error::InvalidInput);
        }
        let authorization = SuggestionFillRequest::new(
            request.preview_job,
            request.mode,
            SuggestionPolicyIdentity::new(
                lomcp_suggest::POLICY_REVISION,
                Digest::parse(settings.policy.identity_digest())?,
                Digest::parse(lomcp_suggest::COMPONENT_BUILD_SHA256)?,
            )?,
            request.decisions,
        )?;
        self.submit_owned_inner(
            request.submission,
            cancel,
            Some((authorization, settings.audit)),
        )
        .await
    }
    async fn submit_owned_inner(
        &self,
        request: NativeSubmission,
        cancel: Cancellation,
        suggested_fill: Option<(SuggestionFillRequest, PrivateAuditPolicy)>,
    ) -> Result<OwnedSubmission, Error> {
        let guard = crate::native::CancelOnDrop(cancel.clone());
        if self.shared.shutdown.is_cancelled() {
            return Err(Error::ShuttingDown);
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if request.timeout.is_zero() || request.timeout > Duration::from_secs(1800) {
            return Err(Error::InvalidInput);
        }
        // Package security limits are operator policy. A caller cannot weaken
        // them using a serialized FillOptions.limits field.
        let limits =
            serde_json::to_vec(&request.options.limits).map_err(|_| Error::InvalidInput)?;
        if limits
            != serde_json::to_vec(&docx_template::Limits::default())
                .map_err(|_| Error::InvalidInput)?
        {
            return Err(Error::InvalidInput);
        }
        let document_request = if request.operation == Operation::Document {
            Some(
                serde_json::from_str::<document::Request>(&request.values_json)
                    .map_err(|_| Error::InvalidInput)?,
            )
        } else {
            None
        };
        if request.operation == Operation::Fill {
            docx_template::parse_values_json(request.values_json.as_bytes())
                .map_err(|_| Error::InvalidInput)?;
        }
        let target = match &document_request {
            Some(document::Request::Create { name, document }) => {
                docx_template::document_create::validate(document)
                    .map_err(|_| Error::InvalidInput)?;
                Some(lomcp_job_store::WriteTarget::New(
                    lomcp_workspace::DocumentName::parse(name).map_err(|_| Error::InvalidInput)?,
                ))
            }
            Some(document::Request::Save {
                expected_input_sha256,
                document_id,
                expected_revision,
            }) => {
                Digest::parse(expected_input_sha256).map_err(|_| Error::InvalidInput)?;
                if !(1..i64::MAX as u64).contains(expected_revision) {
                    return Err(Error::InvalidInput);
                }
                Some(lomcp_job_store::WriteTarget::Save {
                    id: lomcp_workspace::DocumentId::parse(document_id)
                        .map_err(|_| Error::InvalidInput)?,
                    expected_revision: *expected_revision,
                })
            }
            Some(document::Request::SaveAs {
                expected_input_sha256,
                name,
            }) => {
                Digest::parse(expected_input_sha256).map_err(|_| Error::InvalidInput)?;
                Some(lomcp_job_store::WriteTarget::New(
                    lomcp_workspace::DocumentName::parse(name).map_err(|_| Error::InvalidInput)?,
                ))
            }
            Some(document::Request::EditBlocks {
                expected_input_sha256,
                edits,
            }) => {
                docx_template::document_blocks::validate_request(expected_input_sha256, edits)
                    .map_err(|_| Error::InvalidInput)?;
                None
            }
            Some(document::Request::Edit {
                expected_input_sha256,
                edits,
            }) => {
                docx_template::document_edit::validate_request(expected_input_sha256, edits)
                    .map_err(|_| Error::InvalidInput)?;
                None
            }
            _ => None,
        };
        let create = matches!(document_request, Some(document::Request::Create { .. }));
        let produces_artifact = request.operation == Operation::Fill
            || request.operation == Operation::Document
                && !matches!(document_request, Some(document::Request::Info {}));
        let ticket = self.shared.io.reserve_cancellation()?;
        let shared = self.shared.clone();
        let enqueued = self
            .blocking(IoOperation::Admission, move || {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let body = Body {
                    options: request.options,
                    values: serde_json::value::RawValue::from_string(request.values_json)
                        .map_err(|_| Error::InvalidInput)?,
                };
                let body = CanonicalJson::parse(
                    &serde_json::to_string(&body).map_err(|_| Error::InvalidInput)?,
                )?;
                let context = CanonicalJson::parse(
                &json!({"schema":"native/v2", "policy_revision":shared.policy_revision.as_str()})
                    .to_string(),
            )?;
                let submission = lomcp_job_store::Submission {
                    tenant: request.tenant.clone(),
                    operation: request.operation,
                    input_digest: Digest::of(request.template.as_bytes()),
                    engine_revision: Digest::parse(ENGINE_REVISION)?,
                    context,
                    body,
                    idempotency_key: request.idempotency_key,
                    reserve_bytes: if produces_artifact {
                        MAX_OUTPUT_BYTES as u64
                    } else {
                        0
                    },
                    timeout_ms: request.timeout.as_millis() as i64,
                };
                let replayed = if suggested_fill.is_none() {
                    shared.store.peek_native(&submission)?
                } else {
                    None
                };
                let result = if let Some(replayed) = replayed {
                    replayed
                } else {
                    let source =
                        resolve_source(&shared, &request.tenant, &request.template, create)?;
                    let admission = lomcp_job_store::NativeAdmission { source, target };
                    match suggested_fill {
                        Some((authorization, audit)) => shared.store.enqueue_suggested_fill(
                            submission,
                            admission,
                            authorization,
                            audit,
                        )?,
                        None => shared.store.enqueue_native(submission, admission)?,
                    }
                };
                let owned = OwnedSubmission::new(result, ticket, request.tenant);
                if cancel.is_cancelled() {
                    drop(owned);
                    return Err(Error::Cancelled);
                }
                Ok::<_, Error>(owned)
            })
            .await??;
        self.shared.notify.notify_waiters();
        drop(guard);
        Ok(enqueued)
    }
}

fn resolve_source(
    shared: &Shared,
    tenant_id: &TenantId,
    template: &str,
    create: bool,
) -> Result<lomcp_job_store::InputRef, Error> {
    use lomcp_job_store::InputRef;
    if create {
        return Ok(InputRef::Empty);
    }
    if let Ok(id) = lomcp_workspace::DocumentId::parse(template) {
        return Ok(InputRef::Document(id));
    }
    if let Ok(id) = lomcp_workspace::ArtifactId::parse(template) {
        return Ok(InputRef::Artifact(id));
    }
    if let Ok(digest) = Digest::parse(template) {
        return Ok(InputRef::Content(digest));
    }
    let alias = InboxName::parse(template)?;
    let tenant = shared.workspace.tenant(tenant_id)?;
    let digest = match shared.store.resolve_template(tenant_id, &alias) {
        Ok(digest) => {
            tenant.read_cas(&digest, shared.max_upload)?;
            digest
        }
        Err(lomcp_job_store::Error::NotFound) => {
            let bytes = tenant.read_inbox(&alias, shared.max_upload)?;
            shared
                .store
                .import_template(tenant_id, &alias, &bytes, shared.max_upload)?
        }
        Err(error) => return Err(error.into()),
    };
    Ok(InputRef::Cas(digest))
}

async fn worker_loop(shared: Arc<Shared>, phase: TaskPhase) {
    loop {
        if shared.shutdown.is_cancelled() {
            break;
        }
        phase.set(Phase::Claiming);
        let store = shared.store.clone();
        let claim = shared
            .io
            .internal(IoOperation::WorkerMetadata, move || store.claim())
            .await;
        match claim {
            Ok(Ok(Some(lease))) => {
                let lease = Arc::new(lease);
                let result = execute_job(&shared, &lease, &phase).await;
                if let Err(error) = result {
                    let code = match error {
                        Error::Workspace(lomcp_workspace::Error::StorageUnavailable)
                        | Error::Store(lomcp_job_store::Error::Workspace(
                            lomcp_workspace::Error::StorageUnavailable,
                        )) => FailureCode::StorageUnavailable,
                        Error::Workspace(lomcp_workspace::Error::StorageUncertain)
                        | Error::Store(lomcp_job_store::Error::Workspace(
                            lomcp_workspace::Error::StorageUncertain,
                        )) => FailureCode::StorageUncertain,
                        Error::Workspace(lomcp_workspace::Error::Integrity)
                        | Error::Store(lomcp_job_store::Error::Workspace(
                            lomcp_workspace::Error::Integrity,
                        )) => FailureCode::StorageIntegrity,
                        Error::Timeout => FailureCode::Timeout,
                        Error::Engine("DOCUMENT_CONFLICT") => FailureCode::DocumentConflict,
                        Error::Store(lomcp_job_store::Error::DocumentConflict) => {
                            FailureCode::DocumentConflict
                        }
                        Error::Engine("UNSUPPORTED_DOCUMENT") => FailureCode::UnsupportedDocument,
                        Error::Engine("OUTPUT_LIMIT") => FailureCode::OutputLimit,
                        Error::Engine("INVALID_VALUE") => FailureCode::InvalidValue,
                        Error::Engine("UNSUPPORTED_TEMPLATE") => FailureCode::UnsupportedTemplate,
                        Error::InvalidInput | Error::Engine(_) => FailureCode::InvalidInput,
                        Error::Cancelled
                        | Error::ShuttingDown
                        | Error::WorkerCrashed
                        | Error::Io(_) => FailureCode::WorkerCrashed,
                        _ => FailureCode::EngineFailure,
                    };
                    phase.set(Phase::RecordingFailure);
                    let store = shared.store.clone();
                    let _ = shared
                        .io
                        .internal(IoOperation::WorkerMetadata, move || {
                            store.fail(&lease, code)
                        })
                        .await;
                }
            }
            _ => {
                phase.set(Phase::Idle);
                tokio::select! {
                    _ = shared.shutdown.cancelled() => break,
                    _ = shared.notify.notified() => (),
                    _ = tokio::time::sleep(Duration::from_millis(100)) => (),
                }
            }
        }
    }
}

async fn execute_job(
    shared: &Arc<Shared>,
    lease: &Arc<Lease>,
    phase: &TaskPhase,
) -> Result<(), Error> {
    phase.set(Phase::Reading);
    if lease.engine_revision.as_str() != ENGINE_REVISION {
        return Err(Error::InvalidInput);
    }
    let context: serde_json::Value =
        serde_json::from_str(lease.context.as_str()).map_err(|_| Error::InvalidInput)?;
    if context.get("schema").and_then(serde_json::Value::as_str) == Some("suggestion-preview/v1") {
        return execute_suggestion_job(shared, lease, phase).await;
    }
    let body: Body = serde_json::from_str(lease.body.as_str()).map_err(|_| Error::InvalidInput)?;
    let document_request = if lease.operation == Operation::Document {
        Some(
            serde_json::from_str::<document::Request>(body.values.get())
                .map_err(|_| Error::InvalidInput)?,
        )
    } else {
        None
    };
    let workspace = shared.workspace.clone();
    let tenant_id = lease.tenant().clone();
    let digest = lease.input_digest.clone();
    let max_upload = shared.max_upload;
    let source_store = shared.store.clone();
    let source_lease = lease.clone();
    let source = shared
        .io
        .internal(IoOperation::WorkerMetadata, move || {
            source_store.job_input(&source_lease)
        })
        .await??;
    let authorization_store = shared.store.clone();
    let authorization_lease = lease.clone();
    let fill_authorization = shared
        .io
        .internal(IoOperation::WorkerMetadata, move || {
            authorization_store.private_fill_authorization(&authorization_lease)
        })
        .await??;
    let pinned_source = source.clone();
    let create = matches!(document_request, Some(document::Request::Create { .. }));
    let input = shared
        .io
        .internal(IoOperation::WorkerInput, move || {
            if create {
                return Ok(Vec::new());
            }
            let tenant = workspace.tenant(&tenant_id)?;
            if let Some(source) = pinned_source {
                let bytes = tenant.read_artifact(&source.artifact.id, &digest, max_upload)?;
                if bytes.len() as u64 != source.artifact.size {
                    return Err(lomcp_workspace::Error::InvalidId("source artifact size"));
                }
                Ok(bytes)
            } else {
                tenant.read_cas(&digest, max_upload)
            }
        })
        .await??;
    phase.set(Phase::Computing);
    metadata_heartbeat(shared, lease, Stage::Computing).await?;
    let cached = if lease.operation == Operation::Analyze {
        let store = shared.store.clone();
        let lease = lease.clone();
        shared
            .io
            .internal(IoOperation::WorkerMetadata, move || {
                store.lookup_analysis(
                    lease.tenant(),
                    &lease.input_digest,
                    &lease.engine_revision,
                    &lease.context,
                    &lease.body,
                )
            })
            .await??
    } else {
        None
    };
    let cancel = Cancellation::default();
    let run = async {
        if let Some(cached) = cached {
            let mut cached: serde_json::Value =
                serde_json::from_str(cached.as_str()).map_err(|_| Error::Protocol)?;
            return Ok(crate::WorkerResult {
                report: cached["analysis"].take(),
                bytes: vec![],
            });
        }
        let mut request = WorkerRequest::new(
            lease.operation,
            body.options,
            body.values.get().into(),
            input,
        );
        if let Some(authorization) = &fill_authorization {
            request = request.with_llm_values(authorization.llm_values_json().into());
        }
        shared
            .supervisor
            .execute(
                request,
                Duration::from_millis(lease.timeout_ms as u64),
                cancel.clone(),
            )
            .await
    };
    let mut heartbeat = tokio::time::interval(Duration::from_millis(250));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let output = crate::computation::compute_with_heartbeat(
        run,
        &shared.shutdown,
        &cancel,
        &mut heartbeat,
        || metadata_heartbeat(shared, lease, Stage::Computing),
    )
    .await?;
    phase.set(Phase::Publishing);
    metadata_heartbeat(shared, lease, Stage::Publishing).await?;
    let publication_shared = shared.clone();
    let publication_lease = lease.clone();
    let publication = shared.io.internal(IoOperation::Publication, move || {
        publish_result(
            &publication_shared,
            &publication_lease,
            output,
            document_request,
            source,
            fill_authorization,
        )
    });
    tokio::pin!(publication);
    loop {
        tokio::select! {
            result = &mut publication => return result?,
            _ = heartbeat.tick() => {
                // Cancellation fences the eventual commit. The bounded backend
                // operation must finish so its receipt/cleanup is not lost.
                let _ = metadata_heartbeat(shared, lease, Stage::Publishing).await;
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSuggestionPreview {
    schema: String,
    input: Input,
    options: FillOptions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SuggestionMarker {
    private_request_sha256: String,
}

async fn execute_suggestion_job(
    shared: &Arc<Shared>,
    lease: &Arc<Lease>,
    phase: &TaskPhase,
) -> Result<(), Error> {
    let settings = shared
        .suggestion_settings
        .clone()
        .ok_or(Error::InvalidInput)?;
    let provider = shared
        .suggestion_provider
        .clone()
        .ok_or(Error::InvalidInput)?;
    phase.set(Phase::Reading);
    let marker: SuggestionMarker =
        serde_json::from_str(lease.body.as_str()).map_err(|_| Error::InvalidInput)?;
    let request_store = shared.store.clone();
    let request_lease = lease.clone();
    let private = shared
        .io
        .internal(IoOperation::WorkerMetadata, move || {
            request_store.private_suggestion_input(&request_lease)
        })
        .await??
        .ok_or(Error::InvalidInput)?;
    if marker.private_request_sha256 != private.request_digest().as_str() {
        return Err(Error::InvalidInput);
    }
    let request: StoredSuggestionPreview =
        serde_json::from_slice(private.semantic_json()).map_err(|_| Error::InvalidInput)?;
    if request.schema != "suggestion-preview-request/v1" || !request.input.opt_in {
        return Err(Error::InvalidInput);
    }
    let source_store = shared.store.clone();
    let source_lease = lease.clone();
    let source = shared
        .io
        .internal(IoOperation::WorkerMetadata, move || {
            source_store.job_input(&source_lease)
        })
        .await??;
    let workspace = shared.workspace.clone();
    let tenant_id = lease.tenant().clone();
    let digest = lease.input_digest.clone();
    let max_upload = shared.max_upload;
    let pinned = source;
    let bytes = shared
        .io
        .internal(IoOperation::WorkerInput, move || {
            let tenant = workspace.tenant(&tenant_id)?;
            if let Some(source) = pinned {
                let bytes = tenant.read_artifact(&source.artifact.id, &digest, max_upload)?;
                if bytes.len() as u64 != source.artifact.size {
                    return Err(lomcp_workspace::Error::InvalidId("source artifact size"));
                }
                Ok(bytes)
            } else {
                tenant.read_cas(&digest, max_upload)
            }
        })
        .await??;
    let (_, contexts) =
        lomcp_suggest::context::from_template(&bytes, &request.options, &request.input)?;
    let plan = Arc::new(lomcp_suggest::plan::Plan::prepare(
        &contexts,
        &request.input,
        settings.limits,
        settings.asset.clone(),
    )?);
    phase.set(Phase::Computing);
    let preview = crate::suggestions::execute(
        shared.io.clone(),
        shared.store.clone(),
        shared.suggestion_slots.clone(),
        shared.shutdown.clone(),
        crate::SuggestionExecution {
            lease: lease.as_ref().clone(),
            plan,
            policy: settings.policy,
            provider,
            budget: settings.budget,
            audit: settings.audit,
            cancel: lomcp_suggest::run::Cancellation::default(),
            timeout: settings.timeout,
        },
    )
    .await?;
    if preview.output.cancelled {
        return Err(Error::Cancelled);
    }
    if preview.output.timed_out {
        return Err(Error::Timeout);
    }
    phase.set(Phase::Publishing);
    let budget = preview.budget.map(|budget| {
        json!({
            "job_charged_tokens":budget.job_charged_tokens,
            "job_token_limit":budget.job_token_limit,
            "current_day_charged_tokens":budget.current_day_charged_tokens,
            "current_day_token_limit":budget.current_day_token_limit,
            "preview_only":budget.preview_only,
            "network_seen":budget.network_seen,
            "pending_calls":budget.pending_calls,
            "unknown_calls":budget.unknown_calls,
        })
    });
    let result = CanonicalJson::parse(
        &json!({
            "job_id":lease.id().as_str(),
            "suggestion_preview":{
                "schema_version":1,
                "template_sha256":lease.input_digest.as_str(),
                "prompt_version":settings.asset.version,
                "execution_sha256":preview.execution_digest.as_str(),
                "suggestions":preview.output.suggestions,
                "skipped":preview.output.skipped,
                "force_preview_only":preview.output.force_preview_only,
                "cache_hits":preview.output.cache_hits,
                "cache_waits":preview.output.cache_waits,
                "budget":budget,
            }
        })
        .to_string(),
    )?;
    let store = shared.store.clone();
    let completion_lease = lease.clone();
    shared
        .io
        .internal(IoOperation::WorkerMetadata, move || {
            store.succeed(&completion_lease, &result, None)
        })
        .await??;
    Ok(())
}

async fn metadata_heartbeat(
    shared: &Arc<Shared>,
    lease: &Arc<Lease>,
    stage: Stage,
) -> Result<(), Error> {
    let store = shared.store.clone();
    let lease = lease.clone();
    shared
        .io
        .internal(IoOperation::WorkerMetadata, move || {
            store.heartbeat(&lease, stage)
        })
        .await??;
    Ok(())
}

fn publish_result(
    shared: &Arc<Shared>,
    lease: &Lease,
    output: crate::WorkerResult,
    document_request: Option<document::Request>,
    source: Option<lomcp_job_store::SourceSnapshot>,
    authorization: Option<lomcp_job_store::PrivateFillAuthorization>,
) -> Result<(), Error> {
    let mut output = output;
    let validated_authorization = match authorization {
        Some(authorization) => {
            if lease.operation != Operation::Fill || output.bytes.is_empty() {
                return Err(Error::Protocol);
            }
            Some(authorization.validate_and_stamp_report(&mut output.report)?)
        }
        None => None,
    };
    match &document_request {
        Some(document::Request::Info {}) => {
            let info: document::DocumentInfo =
                serde_json::from_value(output.report.clone()).map_err(|_| Error::Protocol)?;
            if !output.bytes.is_empty()
                || info.input_sha256 != lease.input_digest.as_str()
                || info.schema_version != 1
                || serde_json::to_vec(&info)
                    .map_err(|_| Error::Protocol)?
                    .len()
                    > 96 * 1024
            {
                return Err(Error::Protocol);
            }
        }
        Some(document::Request::ExtractText {}) => {
            let report: document::ExtractionReport =
                serde_json::from_value(output.report.clone()).map_err(|_| Error::Protocol)?;
            if report.input_sha256 != lease.input_digest.as_str()
                || report.schema_version != 1
                || report.view_revision != document::VIEW_REVISION
                || report.size_bytes != output.bytes.len()
                || report.sha256 != Digest::of(&output.bytes).as_str()
                || report.records != output.bytes.iter().filter(|b| **b == b'\n').count()
                || report.paragraphs > report.records
                || !output.bytes.is_empty() && !output.bytes.ends_with(b"\n")
                || output
                    .bytes
                    .split(|b| *b == b'\n')
                    .take(report.records)
                    .any(|line| line.is_empty() || line.len() >= document::RECORD_LIMIT)
            {
                return Err(Error::Protocol);
            }
        }
        Some(document::Request::Bookmarks {}) => {
            let report: docx_template::bookmarks::BookmarkReport =
                serde_json::from_value(output.report.clone()).map_err(|_| Error::Protocol)?;
            if report.schema_version != 1
                || report.input_sha256 != lease.input_digest.as_str()
                || report.view_revision != docx_template::bookmarks::VIEW_REVISION
                || report.size_bytes != output.bytes.len()
                || report.sha256 != Digest::of(&output.bytes).as_str()
                || report.records != output.bytes.iter().filter(|b| **b == b'\n').count()
                || report.editor_markers.checked_add(report.business_bookmarks)
                    != Some(report.records)
                || !output.bytes.is_empty() && !output.bytes.ends_with(b"\n")
                || output
                    .bytes
                    .split(|b| *b == b'\n')
                    .take(report.records)
                    .any(|line| line.is_empty() || line.len() >= document::RECORD_LIMIT)
            {
                return Err(Error::Protocol);
            }
        }
        Some(document::Request::EditBlocks { edits, .. }) => {
            let report: docx_template::document_blocks::BlockEditReport =
                serde_json::from_value(output.report.clone()).map_err(|_| Error::Protocol)?;
            if report.input_sha256 != lease.input_digest.as_str()
                || report.size_bytes != output.bytes.len()
                || report.output_sha256 != Digest::of(&output.bytes).as_str()
                || output.bytes.is_empty()
                || output.bytes.len() > docx_template::Limits::default().max_zip_bytes
            {
                return Err(Error::Protocol);
            }
            crate::block_edit_report::validate(&report, edits)?;
        }
        Some(document::Request::Edit { edits, .. }) => {
            let report: docx_template::document_edit::EditReport =
                serde_json::from_value(output.report.clone()).map_err(|_| Error::Protocol)?;
            if report.input_sha256 != lease.input_digest.as_str()
                || report.size_bytes != output.bytes.len()
                || report.output_sha256 != Digest::of(&output.bytes).as_str()
                || output.bytes.is_empty()
                || output.bytes.len() > docx_template::Limits::default().max_zip_bytes
                || report.edits.len() != edits.len()
            {
                return Err(Error::Protocol);
            }
            crate::edit_report::validate(&report, edits)?;
        }
        Some(
            request @ (document::Request::Create { .. }
            | document::Request::Save { .. }
            | document::Request::SaveAs { .. }),
        ) => {
            let report: docx_template::document_create::WriteReport =
                serde_json::from_value(output.report.clone()).map_err(|_| Error::Protocol)?;
            let expected = if matches!(request, document::Request::Create { .. }) {
                None
            } else {
                Some(lease.input_digest.as_str())
            };
            if report.schema_version != 1
                || report.input_sha256.as_deref() != expected
                || report.output_sha256 != Digest::of(&output.bytes).as_str()
                || report.size_bytes != output.bytes.len()
                || output.bytes.is_empty()
                || output.bytes.len() > docx_template::Limits::default().max_zip_bytes
            {
                return Err(Error::Protocol);
            }
        }
        None => (),
    }
    let snapshot = matches!(
        document_request,
        Some(document::Request::ExtractText {} | document::Request::Bookmarks {})
    );
    let media_type = if snapshot {
        "application/x-ndjson"
    } else {
        DOCX_MIME
    };
    let tenant = shared.workspace.tenant(lease.tenant())?;
    let artifact = if output.bytes.is_empty() && !snapshot {
        None
    } else {
        let plan = tenant.plan_artifact(&output.bytes, MAX_OUTPUT_BYTES)?;
        shared.store.prepare_publication(lease, &plan)?;
        Some(tenant.publish_planned(&plan, &output.bytes, MAX_OUTPUT_BYTES)?)
    };
    let mut result = match lease.operation {
        Operation::Analyze => {
            let mut analysis = output.report;
            let object = analysis.as_object_mut().ok_or(Error::Protocol)?;
            object.insert("engine_revision".into(), ENGINE_REVISION.into());
            object.insert(
                "policy_revision".into(),
                shared.policy_revision.as_str().into(),
            );
            json!({"analysis":analysis})
        }
        Operation::Fill => json!({
            "summary": {"filled_count":output.report["filled"].as_array().map_or(0, Vec::len), "unfilled_count":output.report["unfilled"].as_array().map_or(0, Vec::len), "defect_count":output.report["defects"].as_array().map_or(0, Vec::len),
                "block_count":output.report["blocks"].as_array().map_or(0, Vec::len),
                "image_count":output.report["filled"].as_array().map_or(0, |tags|tags.iter().filter(|t|t.get("image").is_some()).count()),
                "image_media_parts":output.report["image_package_changes"].as_array().map_or(0, |parts|parts.iter().filter(|p|p["kind"]=="media").count()),
                "block_iterations":output.report["blocks"].as_array().map_or(0, |blocks| blocks.iter().filter_map(|b|b["iterations"].as_u64()).sum::<u64>()),
                "removed_bookmarks":output.report["blocks"].as_array().map_or(0, |blocks| blocks.iter().filter_map(|b|b["removed_bookmarks"].as_u64()).sum::<u64>()),
                "reassigned_ids":output.report["blocks"].as_array().map_or(0, |blocks| blocks.iter().filter_map(|b|b["reassigned_ids"].as_u64()).sum::<u64>())},
            "report":output.report,
        }),
        Operation::Document => json!({"document":match document_request.ok_or(Error::Protocol)? {
            document::Request::Info {}=>json!({"op":"info","info":output.report}),
            document::Request::ExtractText {}=>json!({"op":"extract_text","extraction":output.report,"content_uri":format!("lomcp://documents/{}/text",lease.id().as_str())}),
            document::Request::Bookmarks {}=>json!({"op":"bookmarks","inventory":output.report,"content_uri":format!("lomcp://documents/{}/bookmarks",lease.id().as_str())}),
            document::Request::EditBlocks { .. }=>json!({"op":"edit_blocks","edit":output.report,"saved":false}),
            document::Request::Edit { .. }=>json!({"op":"edit","edit":output.report,"saved":false}),
            document::Request::Create {..}=>json!({"op":"create","creation":output.report,"saved":false}),
            document::Request::Save {..}=>json!({"op":"save","snapshot":output.report,"saved":false}),
            document::Request::SaveAs {..}=>json!({"op":"save_as","snapshot":output.report,"saved":false}),
        }}),
    };
    result["job_id"] = lease.id().as_str().into();
    if let Some(source) = source {
        result["source"] = serde_json::to_value(source).map_err(|_| Error::Protocol)?;
    }
    if let Some(artifact) = &artifact {
        result["artifact"] = json!({"id":artifact.id().as_str(), "sha256":artifact.digest().as_str(), "size_bytes":artifact.size(), "media_type":media_type});
    }
    // Recheck registration after a completion error, including an ambiguous
    // SQLite commit. Fence cleanup before I/O and retain permanent marker keys.
    let committed = (|| -> Result<(), Error> {
        let result = CanonicalJson::parse(&result.to_string())?;
        match validated_authorization.as_ref() {
            Some(authorization) => shared.store.succeed_native_authorized(
                lease,
                &result,
                artifact.as_ref().ok_or(Error::Protocol)?,
                media_type,
                authorization,
            ),
            None => shared
                .store
                .succeed_native(lease, &result, artifact.as_ref(), media_type),
        }?;
        Ok(())
    })();
    if committed.is_err()
        && let Some(artifact) = &artifact
    {
        shared.store.abort_publication(lease.tenant(), artifact)?;
    }
    committed?;
    Ok(())
}

async fn maintenance(shared: Arc<Shared>, phase: TaskPhase) {
    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut recovery_first = true;
    loop {
        phase.set(Phase::Idle);
        tokio::select! {
            biased;
            _ = shared.shutdown.cancelled() => break,
            _ = interval.tick() => {
                // Construct before spawn_blocking: time waiting for a blocking
                // thread is part of the pass, not a fresh budget at execution.
                let budget = IoBudget::new(shared.maintenance_timeout);
                let shared = shared.clone();
                let first = recovery_first;
                recovery_first = !recovery_first;
                let phase = phase.clone();
                phase.set(Phase::MaintenanceQueued);
                let io_shared=shared.clone();
                let _ = io_shared.io.internal(IoOperation::Maintenance, move || {
                    shared.workspace.check_io(&budget)?;
                    phase.set(Phase::RecoveringLeases);
                    shared.store.recover_expired_leases()?;
                    phase.set(Phase::CleaningMetadata);
                    shared.store.cleanup()?;
                    let mut failure = None;
                    if first {
                        phase.set(Phase::RecoveringPublications);
                        if let Err(error) = shared.store.recover_publications_with_budget(&budget) { failure.get_or_insert(error); }
                    }
                    phase.set(Phase::DeletingArtifacts);
                    let cursor = shared.gc_cursor.lock().map_err(|_| Error::WorkerCrashed)?.clone();
                    for deletion in shared.store.artifact_deletions_after(cursor.as_ref(), 100)? {
                        shared.workspace.check_io(&budget)?;
                        *shared.gc_cursor.lock().map_err(|_| Error::WorkerCrashed)? = Some(deletion.id.clone());
                        if let Err(error) = shared.store.delete_artifact_with_budget(&deletion, &budget) { failure.get_or_insert(error); }
                    }
                    if !first {
                        phase.set(Phase::RecoveringPublications);
                        if let Err(error) = shared.store.recover_publications_with_budget(&budget) { failure.get_or_insert(error); }
                    }
                    if let Some(error) = failure { return Err(error.into()); }
                    Ok::<_, Error>(())
                }).await;
            },
        }
    }
}

#[cfg(all(test, unix))]
mod shutdown_tests {
    use super::*;
    use lomcp_suggest::provider::{Format, HttpConfig, Protocol};

    fn test_provider() -> HttpConfig {
        HttpConfig {
            protocol: Protocol::OpenAiChat,
            endpoint: "http://127.0.0.1:65535/v1/chat/completions".into(),
            model: "operator-model".into(),
            api_key_env: "LOMCP_TEST_PROVIDER_KEY".into(),
            format: Format::JsonSchema,
            openai_token_field: Default::default(),
            allow_loopback_http: true,
            timeout_secs: 3,
            anthropic_version: None,
        }
    }

    fn test_runtime() -> (tempfile::TempDir, Runtime) {
        let temp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace.root = temp.path().canonicalize().unwrap().join("data");
        config.server.max_concurrency = 1;
        config.server.shutdown_timeout_secs = 1;
        let runtime = Runtime::open(&config, std::env::current_exe().unwrap()).unwrap();
        (temp, runtime)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provider_secret_is_resolved_before_workspace_mutation_and_stays_private() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("must-not-exist");
        let mut config = Config::default();
        config.workspace.root = root.clone();
        config.server.max_concurrency = 1;
        config.llm.enabled = true;
        config.llm.provider = Some(test_provider());

        assert!(matches!(
            Runtime::open_with_provider_env(&config, std::env::current_exe().unwrap(), |_| None),
            Err(Error::InvalidInput)
        ));
        assert!(!root.exists());

        let runtime =
            Runtime::open_with_provider_env(&config, std::env::current_exe().unwrap(), |_| {
                Some("synthetic-unit-secret".into())
            })
            .unwrap();
        assert!(runtime.suggestions_configured());
        assert!(runtime.configured_suggestion_provider().is_some());
        let public = serde_json::to_string(&config.public_view()).unwrap();
        assert!(!public.contains("operator-model"));
        assert!(!public.contains("LOMCP_TEST_PROVIDER_KEY"));
        assert!(!public.contains("127.0.0.1"));
        runtime.close().await.unwrap();
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configured_external_database_never_silently_uses_sqlite() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("must-not-exist");
        let mut config = Config::parse(
            "[database]\nbackend='postgresql'\nhost='127.0.0.1'\nport=5432\ndatabase='lomcp_test'\ncredentials_file='db.json'\ntls='disable'\nallow_insecure_loopback=true",
        )
        .unwrap();
        config.workspace.root = root.clone();
        assert!(matches!(
            Runtime::open(&config, std::env::current_exe().unwrap()),
            Err(Error::InvalidInput)
        ));
        assert!(!root.exists());
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_close_keeps_unjoined_tasks_for_the_next_close() {
        let (_temp, runtime) = test_runtime();
        let phase = TaskPhase::new();
        phase.set(Phase::Publishing);
        let (send, receive) = tokio::sync::oneshot::channel::<()>();
        runtime
            .tasks
            .lock()
            .await
            .push(TrackedTask::spawn(Role::Worker, phase, async {
                let _ = receive.await;
            }));
        {
            let closing = runtime.close();
            tokio::pin!(closing);
            tokio::select! {
                result = &mut closing => panic!("close must wait for the held task: {result:?}"),
                _ = tokio::time::sleep(Duration::from_millis(30)) => (),
            }
        }
        assert!(!runtime.tasks.lock().await.is_empty());
        send.send(()).unwrap();
        runtime.close().await.unwrap();
        assert!(runtime.tasks.lock().await.is_empty());
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_lock_deadline_reports_unknown_counts_without_blocking() {
        let (_temp, runtime) = test_runtime();
        let guard = runtime.tasks.lock().await;
        let started = std::time::Instant::now();
        let Error::Shutdown(failure) = runtime.close().await.unwrap_err() else {
            panic!("expected shutdown failure");
        };
        assert_eq!(failure.waiting_for, ShutdownWait::Lock);
        assert_eq!(failure.reason, ShutdownReason::Deadline);
        assert_eq!(failure.unjoined_worker_tasks, None);
        assert_eq!(failure.unjoined_maintenance_tasks, None);
        assert!(failure.phases.is_empty());
        assert!(started.elapsed() < Duration::from_millis(1600));
        drop(guard);
        assert!(matches!(runtime.close().await, Err(Error::Shutdown(_))));
        let tasks = std::mem::take(&mut *runtime.tasks.lock().await);
        for task in tasks {
            let _ = task.handle.await;
        }
        runtime.shared.io.finish().await.unwrap();
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_task_is_classified_and_diagnostic_omits_its_panic_payload() {
        let (_temp, runtime) = test_runtime();
        let phase = TaskPhase::new();
        phase.set(Phase::Reading);
        runtime
            .tasks
            .lock()
            .await
            .push(TrackedTask::spawn(Role::Worker, phase, async {
                panic!("synthetic-private-document-value");
            }));
        let error = runtime.close().await.unwrap_err();
        assert_eq!(error.service_code(), "SHUTDOWN_TASK_FAILED");
        let failure = error.shutdown_failure().unwrap();
        assert_eq!(failure.reason, ShutdownReason::TaskFailed);
        assert_eq!(failure.phases.get("reading"), Some(&1));
        let encoded = serde_json::to_string(failure).unwrap();
        assert!(!encoded.contains("synthetic-private"));
        assert!(!error.to_string().contains("synthetic-private"));
        assert!(runtime.tasks.lock().await.is_empty());
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropped_query_is_drained_and_close_failure_is_sticky() {
        let (_temp, runtime) = test_runtime();
        let runtime = Arc::new(runtime);
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let caller = {
            let runtime = runtime.clone();
            tokio::spawn(async move {
                runtime
                    .blocking(IoOperation::Metadata, move || {
                        let _ = entered.send(());
                        // The channel also releases this operation on test panic.
                        let _ = held.recv();
                    })
                    .await
            })
        };
        started.await.unwrap();
        caller.abort();
        let _ = caller.await;
        let started = std::time::Instant::now();
        let failure = runtime.close().await.unwrap_err();
        let failure = failure.shutdown_failure().unwrap();
        assert_eq!(failure.waiting_for, ShutdownWait::Metadata);
        assert_eq!(failure.reason, ShutdownReason::Deadline);
        assert_eq!(failure.unjoined_worker_tasks, Some(0));
        let io = failure.io.as_ref().unwrap();
        assert!(!io.accepting);
        assert_eq!(io.operations.get("metadata_query"), Some(&1));
        assert!(started.elapsed() < Duration::from_millis(1600));
        release.send(()).unwrap();
        runtime.shared.io.finish().await.unwrap();
        // Both later and concurrent observers retain the actual failed close.
        let (first, second) = tokio::join!(runtime.close(), runtime.close());
        assert_eq!(first.unwrap_err().service_code(), "SHUTDOWN_TIMEOUT");
        assert_eq!(second.unwrap_err().service_code(), "SHUTDOWN_TIMEOUT");
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_has_one_deadline_and_aborts_unresponsive_async_tasks() {
        let temp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace.root = temp.path().canonicalize().unwrap().join("data");
        config.server.max_concurrency = 1;
        config.server.shutdown_timeout_secs = 1;
        let runtime = Runtime::open(&config, std::env::current_exe().unwrap()).unwrap();
        let computing = TaskPhase::new();
        computing.set(Phase::Computing);
        let publishing = TaskPhase::new();
        publishing.set(Phase::Publishing);
        let first = TrackedTask::spawn(Role::Worker, computing, std::future::pending::<()>());
        let second = TrackedTask::spawn(Role::Worker, publishing, std::future::pending::<()>());
        let aborted_first = first.handle.abort_handle();
        let aborted_second = second.handle.abort_handle();
        runtime.tasks.lock().await.extend([first, second]);
        let started = std::time::Instant::now();
        let Error::Shutdown(failure) = runtime.close().await.unwrap_err() else {
            panic!("expected a shutdown diagnostic");
        };
        assert_eq!(failure.reason, ShutdownReason::Deadline);
        assert_eq!(failure.waiting_for, ShutdownWait::Worker);
        assert_eq!(failure.unjoined_worker_tasks, Some(2));
        assert_eq!(failure.phases.get("computing"), Some(&1));
        assert_eq!(failure.phases.get("publishing"), Some(&1));
        assert!(started.elapsed() < Duration::from_millis(1600));
        tokio::task::yield_now().await;
        // Await the cancelled handles retained by Runtime; this also proves
        // the timeout branch did not detach those tasks indefinitely.
        let tasks = std::mem::take(&mut *runtime.tasks.lock().await);
        for task in tasks {
            let _ = task.handle.await;
        }
        assert!(aborted_first.is_finished() && aborted_second.is_finished());
        runtime.shared.io.finish().await.unwrap();
        assert!(matches!(runtime.close().await, Err(Error::Shutdown(_))));
    }
}
