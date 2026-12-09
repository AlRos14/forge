pub mod client;
pub mod jsonrpc;
pub mod normalize;
pub mod protocol;

use async_trait::async_trait;
use client::CodexClient;
use executors::{
    AvailabilityInfo, AvailabilityStatus, CodexConfig, DiscoverContext, DiscoveredOptions,
    ExecutionContext, ExecutionOutcome, ExecutionResult, ExecutorError, ExecutorKind,
    HarnessAdapter, LogKind, LogStream, LogWriter, PermissionPolicy, ProcessGroupChild,
};
use protocol::{
    AskForApproval, SandboxMode, ThreadForkParams, ThreadForkResponse, ThreadResumeParams,
    ThreadResumeResponse, ThreadStartParams, ThreadStartResponse, TurnHandle,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio_util::sync::CancellationToken;

const DEFAULT_MAX_OUTPUT_BYTES: u64 = 10 * 1024 * 1024;
const MODEL_DISCOVERY_TIMEOUT_SECONDS: u64 = 10;
pub(crate) const CODEX_SYSTEM_ERROR_FALLBACK: &str = "codex thread entered systemError status";

#[derive(Debug, Deserialize)]
struct CodexModelCatalog {
    #[serde(default)]
    models: Vec<CodexDiscoveredModel>,
}

#[derive(Debug, Deserialize)]
struct CodexDiscoveredModel {
    slug: String,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    supported_reasoning_levels: Vec<CodexReasoningLevel>,
}

#[derive(Debug, Deserialize)]
struct CodexReasoningLevel {
    effort: String,
}

#[derive(Default)]
struct CodexModelOptions {
    models: Vec<String>,
    reasoning_efforts: Vec<String>,
    model_reasoning_efforts: BTreeMap<String, Vec<String>>,
}

#[derive(Clone)]
struct RunningProcess {
    child: Arc<AsyncMutex<ProcessGroupChild>>,
    cancel: CancellationToken,
}

pub struct CodexAdapter {
    processes: Arc<Mutex<HashMap<String, RunningProcess>>>,
}

impl CodexAdapter {
    pub fn new() -> Self {
        Self {
            processes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn resolve_config(ctx: &ExecutionContext) -> CodexConfig {
        let mut config: CodexConfig =
            serde_json::from_value(ctx.agent_config.clone()).unwrap_or_default();
        crate::command::clear_session_arguments(
            &mut config.command_overrides,
            &["--resume", "--resume-thread"],
            &["--continue"],
        );
        if let Some(external_session_id) = ctx.invocation.external_session_id() {
            config.resume_thread_id = Some(external_session_id.to_owned());
            config.resume_thread_in_place = Some(true);
            config.resume_fallback_prompt = None;
        } else {
            config.resume_thread_id = None;
            config.resume_thread_in_place = None;
            config.resume_fallback_prompt = None;
        }
        if ctx
            .task_role_capabilities
            .contains(&executors::TaskRoleCapability::FormalReview)
        {
            config.sandbox = Some("read-only".to_owned());
            config.ask_for_approval = Some("never".to_owned());
            config.permission_policy = Some(executors::PermissionPolicy::Plan);
            config.command_overrides.base_command_override = None;
            config.command_overrides.additional_params = None;
        }
        config
    }

    fn build_command(config: &CodexConfig) -> tokio::process::Command {
        let overrides = &config.command_overrides;
        let builder = crate::command::CommandBuilder::new("codex")
            .adapter_args(vec!["app-server".to_owned()])
            .overrides(overrides);
        let mut cmd = builder.build();
        cmd.kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("NO_COLOR", "1")
            .env("RUST_LOG", "error");
        cmd
    }

    fn build_model_discovery_command(bundled_only: bool) -> tokio::process::Command {
        let mut adapter_args = vec!["debug".to_owned(), "models".to_owned()];
        if bundled_only {
            adapter_args.push("--bundled".to_owned());
        }
        let builder = crate::command::CommandBuilder::new("codex").adapter_args(adapter_args);
        let mut command = builder.build();
        command.env("NO_COLOR", "1");
        command
    }

    fn thread_start_params(config: &CodexConfig, worktree_path: &str) -> ThreadStartParams {
        let permission = config.permission_policy.clone().unwrap_or_default();
        let fallback_sandbox = match permission {
            PermissionPolicy::Auto | PermissionPolicy::Supervised => SandboxMode::WorkspaceWrite,
            PermissionPolicy::Plan => SandboxMode::ReadOnly,
        };
        let fallback_approval = match permission {
            PermissionPolicy::Auto => AskForApproval::Never,
            PermissionPolicy::Supervised | PermissionPolicy::Plan => AskForApproval::OnRequest,
        };

        let mut config_overrides = HashMap::new();
        if let Some(effort) = &config.model_reasoning_effort {
            config_overrides.insert(
                "model_reasoning_effort".to_owned(),
                Value::String(effort.clone()),
            );
        }
        if let Some(summary) = &config.model_reasoning_summary {
            config_overrides.insert(
                "model_reasoning_summary".to_owned(),
                Value::String(summary.clone()),
            );
        }
        if let Some(profile) = &config.profile {
            config_overrides.insert("profile".to_owned(), Value::String(profile.clone()));
        }
        if let Some(include) = config.include_apply_patch_tool {
            config_overrides.insert("include_apply_patch_tool".to_owned(), Value::Bool(include));
        }

        ThreadStartParams {
            model: config.model.clone(),
            model_provider: None,
            cwd: Some(worktree_path.to_owned()),
            approval_policy: Some(AskForApproval::from_config(
                config.ask_for_approval.as_deref(),
                fallback_approval,
            )),
            sandbox: Some(SandboxMode::from_config(
                config.sandbox.as_deref(),
                fallback_sandbox,
            )),
            config: (!config_overrides.is_empty()).then_some(config_overrides),
            base_instructions: config
                .base_instructions
                .clone()
                .or_else(|| config.prompt_template.clone()),
            developer_instructions: config.developer_instructions.clone(),
            service_tier: None,
        }
    }

    fn insert_process(
        &self,
        execution_id: String,
        running: RunningProcess,
    ) -> Result<(), ExecutorError> {
        self.processes
            .lock()
            .map_err(|_| ExecutorError::Other("process map lock poisoned".to_owned()))?
            .insert(execution_id, running);
        Ok(())
    }

    fn remove_process(&self, execution_id: &str) -> Result<(), ExecutorError> {
        self.processes
            .lock()
            .map_err(|_| ExecutorError::Other("process map lock poisoned".to_owned()))?
            .remove(execution_id);
        Ok(())
    }
}

/// Read the current Codex account rate-limit snapshot without starting a model turn.
pub async fn query_account_usage(config: &CodexConfig) -> Result<Value, ExecutorError> {
    let mut command = CodexAdapter::build_command(config);
    command.stderr(Stdio::null());
    let mut child = command.spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| ExecutorError::Other("Codex usage probe has no stdin".to_owned()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ExecutorError::Other("Codex usage probe has no stdout".to_owned()))?;
    let cancel = CancellationToken::new();
    let client = CodexClient::spawn(stdin, stdout, ".", cancel.clone());

    let result = async {
        client.initialize().await?;
        client.initialized().await?;
        tokio::time::timeout(Duration::from_secs(20), client.account_rate_limits())
            .await
            .map_err(|_| ExecutorError::Other("Codex account usage probe timed out".to_owned()))?
    }
    .await;

    cancel.cancel();
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}

impl Default for CodexAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
trait CodexSessionClient {
    async fn thread_start(
        &mut self,
        params: ThreadStartParams,
    ) -> Result<ThreadStartResponse, ExecutorError>;

    async fn thread_fork(
        &mut self,
        params: ThreadForkParams,
    ) -> Result<ThreadForkResponse, ExecutorError>;

    async fn thread_resume(
        &mut self,
        params: ThreadResumeParams,
    ) -> Result<ThreadResumeResponse, ExecutorError>;

    async fn turn_start(
        &mut self,
        thread_id: String,
        prompt: String,
    ) -> Result<TurnHandle, ExecutorError>;
}

#[async_trait]
impl CodexSessionClient for CodexClient {
    async fn thread_start(
        &mut self,
        params: ThreadStartParams,
    ) -> Result<ThreadStartResponse, ExecutorError> {
        CodexClient::thread_start(self, params).await
    }

    async fn thread_fork(
        &mut self,
        params: ThreadForkParams,
    ) -> Result<ThreadForkResponse, ExecutorError> {
        CodexClient::thread_fork(self, params).await
    }

    async fn thread_resume(
        &mut self,
        params: ThreadResumeParams,
    ) -> Result<ThreadResumeResponse, ExecutorError> {
        CodexClient::thread_resume(self, params).await
    }

    async fn turn_start(
        &mut self,
        thread_id: String,
        prompt: String,
    ) -> Result<TurnHandle, ExecutorError> {
        CodexClient::turn_start(self, thread_id, prompt).await
    }
}

#[async_trait]
impl HarnessAdapter for CodexAdapter {
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Codex
    }

    fn check_availability(&self) -> AvailabilityInfo {
        let codex_home = std::env::var("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dirs_path("codex"));

        availability_from_codex_home(&codex_home)
    }

    fn detect(&self, config: &Value) -> AvailabilityInfo {
        let configured_home = config
            .get("env")
            .and_then(Value::as_object)
            .and_then(|env| env.get("CODEX_HOME"))
            .and_then(Value::as_str)
            .map(PathBuf::from);
        let codex_home = configured_home.unwrap_or_else(|| {
            std::env::var("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| dirs_path("codex"))
        });
        availability_from_codex_home(&codex_home)
    }

    fn normalize_config(
        &self,
        config: &Value,
        overrides: &executors::ExecutionOverrides,
    ) -> Result<Value, ExecutorError> {
        executors::normalize_harness_config::<CodexConfig>(self.kind(), config, overrides)
    }

    fn capabilities(&self, _config: &Value) -> executors::HarnessCapabilities {
        use executors::CapabilitySupport as S;
        crate::C {
            resume: S::Native,
            cancel: S::Emulated,
            structured_events: S::Native,
            usage_reporting: S::Native,
            account_usage_observation: S::Native,
            model_selection: S::Native,
            reasoning_controls: S::Native,
            approval_policy: S::Native,
            sandbox_controls: S::Native,
            planning: S::Unsupported,
            review_mode: S::Unsupported,
            fork: S::Unsupported,
            steer: S::Unsupported,
            pause_resume: S::Unsupported,
            compaction: S::Unsupported,
            subagents: S::Unsupported,
        }
    }

    fn interpret_execution_policy(&self, config: &Value) -> executors::HarnessPolicyInterpretation {
        let permission = config
            .get("permission_policy")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let isolation =
            config
                .get("sandbox")
                .and_then(Value::as_str)
                .unwrap_or(if permission == "plan" {
                    "read-only"
                } else {
                    "workspace-write"
                });
        executors::HarnessPolicyInterpretation {
            permission_policy: permission.to_owned(),
            isolation_posture: isolation.to_owned(),
        }
    }

    fn executable_name(&self) -> Option<String> {
        Some("codex".to_owned())
    }

    async fn observe_usage(
        &self,
        config: &Value,
        cancel: CancellationToken,
    ) -> Result<Option<executors::UsageObservation>, ExecutorError> {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let config = serde_json::from_value::<CodexConfig>(config.clone()).map_err(|error| {
            ExecutorError::Other(format!("invalid Codex usage config: {error}"))
        })?;
        let value = query_account_usage(&config).await?;
        Ok(Some(executors::UsageObservation {
            value,
            source: Some("codex_account_rate_limits".to_owned()),
        }))
    }

    async fn discover_options(
        &self,
        _ctx: DiscoverContext,
    ) -> Result<DiscoveredOptions, ExecutorError> {
        let (discovered, warning) = match discover_codex_model_options().await {
            Ok(discovered) => (discovered, None),
            Err(error) => (CodexModelOptions::default(), Some(error.to_string())),
        };
        Ok(DiscoveredOptions {
            models: discovered.models,
            permission_policies: vec!["auto".into(), "supervised".into(), "plan".into()],
            cli_specific: json!({
                "sandbox_modes": ["read-only", "workspace-write", "danger-full-access"],
                "approval_modes": ["never", "on-request", "on-failure", "unless-trusted"],
                "reasoning_efforts": discovered.reasoning_efforts,
                "model_reasoning_efforts": discovered.model_reasoning_efforts,
            }),
            warning,
        })
    }

    async fn execute(&self, ctx: ExecutionContext) -> Result<ExecutionResult, ExecutorError> {
        let config = Self::resolve_config(&ctx);
        let mut command = Self::build_command(&config);
        command.current_dir(&ctx.worktree_path);
        let mut child = ProcessGroupChild::spawn(&mut command)?;

        let stdout = match child.inner().stdout.take() {
            Some(stdout) => stdout,
            None => {
                let cleanup = cleanup_child(&mut child).await;
                return Err(ExecutorError::Other(cleanup.map_or_else(
                    |error| {
                        format!(
                            "failed to capture codex stdout; process-group cleanup failed: {error}"
                        )
                    },
                    |_| "failed to capture codex stdout".to_owned(),
                )));
            }
        };
        let stdin = match child.inner().stdin.take() {
            Some(stdin) => stdin,
            None => {
                let cleanup = cleanup_child(&mut child).await;
                return Err(ExecutorError::Other(cleanup.map_or_else(
                    |error| {
                        format!(
                            "failed to capture codex stdin; process-group cleanup failed: {error}"
                        )
                    },
                    |_| "failed to capture codex stdin".to_owned(),
                )));
            }
        };
        let stderr = match child.inner().stderr.take() {
            Some(stderr) => stderr,
            None => {
                let cleanup = cleanup_child(&mut child).await;
                return Err(ExecutorError::Other(cleanup.map_or_else(
                    |error| {
                        format!(
                            "failed to capture codex stderr; process-group cleanup failed: {error}"
                        )
                    },
                    |_| "failed to capture codex stderr".to_owned(),
                )));
            }
        };

        let cancel = CancellationToken::new();
        let child = Arc::new(AsyncMutex::new(child));
        let mut cleanup_guard = crate::command::GroupKillOnDrop::new(child.clone());
        if let Err(registration_error) = self.insert_process(
            ctx.execution_id.clone(),
            RunningProcess {
                child: child.clone(),
                cancel: cancel.clone(),
            },
        ) {
            let cleanup_result = {
                let mut child = child.lock().await;
                crate::command::kill_group_and_wait(&mut child).await
            };
            if let Err(cleanup_error) = cleanup_result {
                return Err(ExecutorError::Other(format!(
                    "Codex process registration failed ({registration_error}); child termination failed ({cleanup_error})"
                )));
            }
            cleanup_guard.disarm();
            return Err(registration_error);
        }

        let writer = Arc::new(AsyncMutex::new(
            LogWriter::new(
                &ctx.logs_path,
                ctx.execution_id.clone(),
                DEFAULT_MAX_OUTPUT_BYTES,
            )
            .with_runtime_secret_redactions(&ctx.agent_config),
        ));
        {
            let mut w = writer.lock().await;
            if let Some(sender) = ctx.log_sender.clone() {
                w.set_log_sender(sender);
            }
        }
        let (stderr_tx, stderr_rx) = mpsc::channel(256);
        tokio::spawn(read_stderr(stderr, stderr_tx));

        let result = self
            .drive_codex(
                ctx.clone(),
                config,
                stdin,
                stdout,
                stderr_rx,
                writer,
                cancel,
            )
            .await;

        let cleanup_result = {
            let mut guard = child.lock().await;
            cleanup_child(&mut guard).await
        };
        if let Err(cleanup_error) = cleanup_result {
            return Err(ExecutorError::Other(format!(
                "Codex process-group termination could not be verified: {cleanup_error}"
            )));
        }
        cleanup_guard.disarm();
        self.remove_process(&ctx.execution_id)?;

        result
    }

    async fn cancel(&self, execution_id: &str) -> Result<(), ExecutorError> {
        let running = self
            .processes
            .lock()
            .map_err(|_| ExecutorError::Other("process map lock poisoned".to_owned()))?
            .get(execution_id)
            .cloned();

        if let Some(running) = running {
            running.cancel.cancel();
            let mut child = running.child.lock().await;
            crate::command::kill_group_and_wait(&mut child).await?;
        }

        Ok(())
    }
}

impl CodexAdapter {
    async fn start_codex_session<C>(
        config: &CodexConfig,
        ctx: &ExecutionContext,
        client: &mut C,
    ) -> Result<(String, Option<String>), ExecutorError>
    where
        C: CodexSessionClient + Send,
    {
        if let Some(resume_thread_id) = config.resume_thread_id.clone() {
            if config.resume_thread_in_place.unwrap_or(false) {
                // Follow-up/chat resumes must continue the same Codex thread so
                // history and token cache are preserved. Each Forge turn starts a
                // fresh app-server process, so reload the saved thread before
                // sending the follow-up turn.
                let resumed_thread_id = match client
                    .thread_resume(ThreadResumeParams::from_start(
                        resume_thread_id.clone(),
                        Self::thread_start_params(config, &ctx.worktree_path),
                    ))
                    .await
                {
                    Ok(response) => {
                        response.thread_id().map(ToOwned::to_owned).ok_or_else(|| {
                            ExecutorError::Other(
                                "codex thread/resume response missing thread id".to_owned(),
                            )
                        })?
                    }
                    Err(error) if is_missing_codex_thread_error(&error) => {
                        return Err(ExecutorError::Unavailable(format!(
                            "Codex HarnessSession {resume_thread_id} is unavailable; resume cannot start a fresh thread"
                        )));
                    }
                    Err(error) => return Err(error),
                };
                if resumed_thread_id != resume_thread_id {
                    return Err(ExecutorError::Unavailable(format!(
                        "Codex returned thread {resumed_thread_id} for requested HarnessSession {resume_thread_id}"
                    )));
                }
                let turn = client
                    .turn_start(resumed_thread_id.clone(), ctx.description.clone())
                    .await?;
                return Ok((resumed_thread_id, turn.turn_id));
            }
            let thread_params = Self::thread_start_params(config, &ctx.worktree_path);
            let fork = client
                .thread_fork(ThreadForkParams::from_start(
                    resume_thread_id,
                    thread_params,
                ))
                .await?;
            let forked_thread_id = fork.thread_id().map(ToOwned::to_owned).ok_or_else(|| {
                ExecutorError::Other("codex thread/fork response missing thread id".to_owned())
            })?;
            let turn = client
                .turn_start(forked_thread_id.clone(), ctx.description.clone())
                .await?;
            Ok((forked_thread_id, turn.turn_id))
        } else {
            let thread_params = Self::thread_start_params(config, &ctx.worktree_path);
            let response = client.thread_start(thread_params).await?;
            let thread_id = response.thread_id().map(ToOwned::to_owned).ok_or_else(|| {
                ExecutorError::Other("codex thread/start response missing thread id".to_owned())
            })?;
            let turn = client
                .turn_start(thread_id.clone(), ctx.description.clone())
                .await?;
            Ok((thread_id, turn.turn_id))
        }
    }

    #[allow(clippy::too_many_arguments)] // pre-existing warning, out of scope for this change
    async fn drive_codex(
        &self,
        ctx: ExecutionContext,
        config: CodexConfig,
        stdin: tokio::process::ChildStdin,
        stdout: tokio::process::ChildStdout,
        stderr_rx: mpsc::Receiver<String>,
        writer: Arc<AsyncMutex<LogWriter>>,
        cancel: CancellationToken,
    ) -> Result<ExecutionResult, ExecutorError> {
        let mut client = CodexClient::spawn(stdin, stdout, &ctx.worktree_path, cancel.clone());

        client.initialize().await?;
        client.initialized().await?;

        let (thread_id, turn_id) = Self::start_codex_session(&config, &ctx, &mut client).await?;

        write_shared_log(
            &writer,
            LogKind::SessionInfo,
            json!({ "thread_id": thread_id }),
        )
        .await?;

        let run = client
            .run_until_turn_complete(
                &thread_id,
                turn_id.as_deref(),
                writer.clone(),
                stderr_rx,
                ctx.heartbeat_interval_seconds,
            )
            .await?;
        let mut outcome = run.outcome.unwrap_or(ExecutionOutcome::Failed);
        let mut summary = run.summary;
        let mut usage = run.usage;
        let mut account_usage = run.account_usage;
        let mut quota_exhausted = run.quota_exhausted;
        let mut error = run.error;

        if outcome == ExecutionOutcome::Cancelled {
            let _ = client.cancel_turn(thread_id.clone(), turn_id).await;
        }

        let auto_commit = config.auto_commit.unwrap_or(true)
            && ctx.has_repository_workspace
            && ctx.role != "project_copilot";
        let group_worktrees =
            executors::workspace_group_writable_paths(Path::new(&ctx.worktree_path));
        // Commit reminder: if completed but worktree is dirty, nudge Codex once
        if group_worktrees.is_none()
            && auto_commit
            && outcome == ExecutionOutcome::Completed
            && let Ok(false) = git::is_worktree_clean(Path::new(&ctx.worktree_path)).await
        {
            let status_lines = git::status_porcelain(Path::new(&ctx.worktree_path))
                .await
                .unwrap_or_default()
                .join("\n");
            let reminder = format!(
                "You have uncommitted changes in the worktree. \
                 Please stage and commit them with a descriptive message before stopping.\n{status_lines}"
            );
            let followup = async {
                let handle = client.turn_start(thread_id.clone(), reminder).await?;
                let (_, empty_rx) = mpsc::channel(1);
                client
                    .run_until_turn_complete(
                        &thread_id,
                        handle.turn_id.as_deref(),
                        writer.clone(),
                        empty_rx,
                        ctx.heartbeat_interval_seconds,
                    )
                    .await
            }
            .await;
            match followup {
                Ok(followup) => {
                    outcome = followup.outcome.unwrap_or(outcome);
                    // Classification belongs to the final turn, including
                    // an ordinary failure after a recovered main turn.
                    quota_exhausted = followup.quota_exhausted;
                    error = followup.error;
                    if let Some(s) = followup.summary {
                        summary = Some(s);
                    }
                    usage = merge_usage(usage, followup.usage);
                    if followup.account_usage.is_some() {
                        account_usage = followup.account_usage;
                    }
                }
                Err(followup_error) => {
                    if let Some(error) = followup_quota_error(
                        followup_error,
                        usage.clone(),
                        account_usage.as_ref(),
                        &config,
                    ) {
                        return Err(error);
                    }
                }
            }
        }

        if outcome == ExecutionOutcome::Failed
            && let Some(signal) = quota_exhausted.as_ref()
        {
            return Err(usage_exhausted_error(
                signal,
                account_usage.as_ref(),
                usage,
                &config,
            ));
        }

        if outcome != ExecutionOutcome::Completed {
            let error = match outcome {
                ExecutionOutcome::Completed => None,
                ExecutionOutcome::Cancelled => Some("codex execution cancelled".to_owned()),
                ExecutionOutcome::Failed => error
                    .or_else(|| summary.clone())
                    .or_else(|| Some("codex turn failed".to_owned())),
            };
            return Ok(ExecutionResult {
                status: outcome.clone(),
                after_sha: None,
                agent_session_id: run.thread_id.or(Some(thread_id)),
                summary,
                error,
                usage: usage.map(|usage| usage_with_model(usage, &config)),
                account_usage,
                ..Default::default()
            });
        }

        let agent_session_id = run.thread_id.or(Some(thread_id));
        if !auto_commit {
            return Ok(ExecutionResult {
                status: ExecutionOutcome::Completed,
                after_sha: if group_worktrees.is_some()
                    || !ctx.has_repository_workspace
                    || ctx.role == "project_copilot"
                {
                    None
                } else {
                    git::get_current_sha(Path::new(&ctx.worktree_path))
                        .await
                        .ok()
                },
                agent_session_id,
                assistant_output: summary.clone(),
                summary,
                error: None,
                usage: usage.map(|usage| usage_with_model(usage, &config)),
                account_usage,
                ..Default::default()
            });
        }
        let subject = crate::commit::build_commit_subject(Some(&ctx.description), &ctx.task_id);
        let after_sha = if let Some(worktrees) = group_worktrees {
            for worktree in worktrees {
                if let Err(error) =
                    crate::commit::commit_worktree_changes(&worktree, &subject, &ctx.agent_config)
                        .await
                {
                    return Ok(ExecutionResult {
                        status: ExecutionOutcome::Failed,
                        after_sha: None,
                        agent_session_id,
                        summary,
                        error: Some(error.to_string()),
                        usage: usage.map(|usage| usage_with_model(usage, &config)),
                        account_usage,
                        ..Default::default()
                    });
                }
            }
            None
        } else {
            match crate::commit::commit_worktree_changes(
                Path::new(&ctx.worktree_path),
                &subject,
                &ctx.agent_config,
            )
            .await
            {
                Ok(Some(sha)) => Some(sha),
                Ok(None) => git::get_current_sha(Path::new(&ctx.worktree_path))
                    .await
                    .ok(),
                Err(error) => {
                    return Ok(ExecutionResult {
                        status: ExecutionOutcome::Failed,
                        after_sha: None,
                        agent_session_id,
                        summary,
                        error: Some(error.to_string()),
                        usage: usage.map(|usage| usage_with_model(usage, &config)),
                        account_usage,
                        ..Default::default()
                    });
                }
            }
        };

        Ok(ExecutionResult {
            status: ExecutionOutcome::Completed,
            after_sha,
            agent_session_id,
            assistant_output: summary.clone(),
            summary,
            error: None,
            usage: usage.map(|usage| usage_with_model(usage, &config)),
            account_usage,
            ..Default::default()
        })
    }
}

fn is_missing_codex_thread_error(error: &ExecutorError) -> bool {
    error
        .to_string()
        .to_ascii_lowercase()
        .contains("thread not found")
}

fn merge_usage(
    current: Option<executors::TokenUsage>,
    next: Option<executors::TokenUsage>,
) -> Option<executors::TokenUsage> {
    match (current, next) {
        (None, next) => next,
        (current, None) => current,
        (Some(mut current), Some(next)) => {
            current.input_tokens += next.input_tokens;
            current.output_tokens += next.output_tokens;
            current.cache_read_tokens += next.cache_read_tokens;
            current.cache_write_tokens += next.cache_write_tokens;
            current.cost_usd = match (current.cost_usd, next.cost_usd) {
                (Some(left), Some(right)) => Some(left + right),
                (left, None) => left,
                (None, right) => right,
            };
            if current.model.is_none() {
                current.model = next.model;
            }
            Some(current)
        }
    }
}

fn usage_with_model(
    mut usage: executors::TokenUsage,
    config: &CodexConfig,
) -> executors::TokenUsage {
    if usage.model.is_none() {
        usage.model = config.model.clone();
    }
    usage
}

pub(crate) fn codex_event_error_message(raw: &Value) -> Option<String> {
    if is_system_error_status(raw) {
        return Some(
            extract_error_message(raw).unwrap_or_else(|| CODEX_SYSTEM_ERROR_FALLBACK.to_owned()),
        );
    }

    if is_error_notification(raw) {
        return extract_error_message(raw);
    }

    if normalize::is_turn_completed(raw) {
        return turn_completed_error_message(raw);
    }

    None
}

/// Structured quota evidence from a provider error channel. Assistant text is
/// never inspected; only Codex error notifications, system-error statuses, and
/// terminal turn errors participate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CodexQuotaSignal {
    pub retry_after: Option<Duration>,
}

pub(crate) fn codex_quota_signal(raw: &Value) -> Option<CodexQuotaSignal> {
    if raw.pointer("/params/willRetry").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let message = codex_event_error_message(raw)?;
    let error_values = codex_error_values(raw);
    let structured = error_values.iter().any(|value| contains_quota_code(value));
    if !structured && !quota_message_is_exhausted(&message) {
        return None;
    }

    let mut retry_candidates = Vec::new();
    for value in error_values {
        collect_structured_retry_after(value, &mut retry_candidates);
    }
    Some(CodexQuotaSignal {
        retry_after: retry_candidates
            .into_iter()
            .filter(|delay| !delay.is_zero())
            .max(),
    })
}

// A quota rejection before the reminder turn starts is still an availability
// failure, and must retain the actual usage from the completed main turn.
fn followup_quota_error(
    error: ExecutorError,
    main_usage: Option<executors::TokenUsage>,
    account_usage: Option<&Value>,
    config: &CodexConfig,
) -> Option<ExecutorError> {
    let ExecutorError::UsageExhausted { retry_after, usage } = error else {
        return None;
    };
    Some(usage_exhausted_error(
        &CodexQuotaSignal { retry_after },
        account_usage,
        merge_usage(main_usage, usage),
        config,
    ))
}

fn usage_exhausted_error(
    signal: &CodexQuotaSignal,
    account_usage: Option<&Value>,
    usage: Option<executors::TokenUsage>,
    config: &CodexConfig,
) -> ExecutorError {
    let retry_after = signal
        .retry_after
        .into_iter()
        .chain(account_usage.and_then(codex_account_retry_after))
        .max();
    ExecutorError::UsageExhausted {
        retry_after,
        usage: usage.map(|usage| usage_with_model(usage, config)),
    }
}

pub(crate) fn codex_account_retry_after(account_usage: &Value) -> Option<Duration> {
    fn exhausted_windows(value: &Value, delays: &mut Vec<Duration>) {
        match value {
            Value::Object(object) => {
                // A reset on a non-exhausted window is not a quota recovery
                // hint. All exhausted windows must reset before retrying.
                if object
                    .get("usedPercent")
                    .and_then(Value::as_f64)
                    .is_some_and(|used| used >= 100.0)
                {
                    collect_structured_retry_after(value, delays);
                } else {
                    for nested in object.values() {
                        exhausted_windows(nested, delays);
                    }
                }
            }
            Value::Array(values) => {
                for nested in values {
                    exhausted_windows(nested, delays);
                }
            }
            _ => {}
        }
    }
    let mut delays = Vec::new();
    exhausted_windows(account_usage, &mut delays);
    delays.into_iter().filter(|delay| !delay.is_zero()).max()
}

fn codex_error_values(raw: &Value) -> Vec<&Value> {
    let paths: &[&[&str]] = if is_error_notification(raw) {
        &[
            &["params", "error"],
            &["params", "error", "data"],
            &["params", "error", "details"],
            &["params"],
        ]
    } else if is_system_error_status(raw) {
        &[&["params", "status", "error"], &["params", "status"]]
    } else if normalize::is_turn_completed(raw) {
        &[
            &["params", "turn", "error"],
            &["params", "turn", "error", "data"],
            &["params", "turn", "error", "details"],
            &["params", "error"],
            &["params", "error", "data"],
            &["params", "error", "details"],
        ]
    } else {
        &[]
    };

    paths
        .iter()
        .filter_map(|path| value_at_path(raw, path))
        .filter(|value| !value.is_null())
        .collect()
}

fn contains_quota_code(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            let key = normalize_structured_key(key);
            if matches!(
                key.as_str(),
                "codexerrorinfo"
                    | "code"
                    | "errorcode"
                    | "errortype"
                    | "kind"
                    | "reason"
                    | "status"
                    | "type"
            ) && quota_code_value(value)
            {
                return true;
            }
            if matches!(key.as_str(), "httpstatuscode" | "statuscode")
                && unsigned_value(value) == Some(429)
            {
                return true;
            }
            contains_quota_code(value)
        }),
        Value::Array(items) => items.iter().any(contains_quota_code),
        _ => false,
    }
}

fn quota_code_value(value: &Value) -> bool {
    match value {
        Value::String(value) => quota_code_is_exhausted(value),
        Value::Object(_) | Value::Array(_) => contains_quota_code(value),
        _ => false,
    }
}

fn quota_code_is_exhausted(value: &str) -> bool {
    let normalized: String = value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect();
    matches!(
        normalized.as_str(),
        "usagelimitexceeded"
            | "usagelimitreached"
            | "insufficientquota"
            | "quotaexceeded"
            | "quotaexhausted"
            | "ratelimitexceeded"
            | "ratelimiterror"
            | "ratelimited"
            | "toomanyrequests"
    )
}

fn quota_message_is_exhausted(message: &str) -> bool {
    let lowered = message.to_lowercase();
    [
        "usage limit",
        "usage_limit",
        "insufficient quota",
        "quota exceeded",
        "quota exhausted",
        "rate limit exceeded",
        "rate_limit_exceeded",
        "rate limited",
        "too many requests",
    ]
    .iter()
    .any(|needle| lowered.contains(needle))
}

fn collect_structured_retry_after(value: &Value, output: &mut Vec<Duration>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let candidate = match normalize_structured_key(key).as_str() {
                    "retryafterms" | "retryaftermillis" | "retrydelayms" => {
                        unsigned_value(value).map(Duration::from_millis)
                    }
                    "retryafterseconds" | "retrydelayseconds" | "retryafter" => {
                        unsigned_value(value).map(Duration::from_secs)
                    }
                    "resetsat" | "resetat" | "resettime" | "resetsattime" => {
                        duration_until_timestamp(value)
                    }
                    _ => None,
                };
                if let Some(candidate) = candidate {
                    output.push(candidate);
                }
                collect_structured_retry_after(value, output);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_structured_retry_after(item, output);
            }
        }
        _ => {}
    }
}

fn normalize_structured_key(key: &str) -> String {
    key.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

fn unsigned_value(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(value) => value.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn duration_until_timestamp(value: &Value) -> Option<Duration> {
    let target = match value {
        Value::Number(number) => normalize_epoch_seconds(number.as_i64()?),
        Value::String(value) => {
            let value = value.trim();
            if let Ok(epoch) = value.parse::<i64>() {
                normalize_epoch_seconds(epoch)
            } else {
                // Codex account windows expose epoch timestamps. Unknown
                // formats keep the normal bounded cooldown as the fallback.
                return None;
            }
        }
        _ => return None,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some(Duration::from_secs(
        target.saturating_sub(now).try_into().ok()?,
    ))
}

fn normalize_epoch_seconds(value: i64) -> i64 {
    if value > 10_000_000_000 {
        value / 1000
    } else {
        value
    }
}

fn is_error_notification(raw: &Value) -> bool {
    raw.get("method").and_then(Value::as_str) == Some("error")
}

fn is_system_error_status(raw: &Value) -> bool {
    raw.get("method").and_then(Value::as_str) == Some("thread/status/changed")
        && value_at_path(raw, &["params", "status", "type"])
            .and_then(Value::as_str)
            .is_some_and(|status| status == "systemError")
}

fn turn_completed_error_message(raw: &Value) -> Option<String> {
    for path in [
        &["params", "turn", "error"][..],
        &["params", "turn", "errorMessage"],
        &["params", "error"],
        &["params", "errorMessage"],
    ] {
        let Some(error) = value_at_path(raw, path) else {
            continue;
        };
        if !error.is_null() {
            return Some(error_message_from_value(error));
        }
    }
    None
}

fn extract_error_message(raw: &Value) -> Option<String> {
    for path in [
        &["params", "status", "message"][..],
        &["params", "status", "error", "message"],
        &["params", "status", "error"],
        &["params", "status", "errorMessage"],
        &["params", "message"],
        &["params", "error", "message"],
        &["params", "error"],
        &["params", "errorMessage"],
    ] {
        if let Some(error) = value_at_path(raw, path) {
            let message = error_message_from_value(error);
            if !message.trim().is_empty() && message != "null" {
                return Some(message);
            }
        }
    }
    None
}

fn error_message_from_value(value: &Value) -> String {
    match value {
        Value::String(message) => error_message_from_str(message),
        Value::Object(_) => extract_nested_error_message(value)
            .unwrap_or_else(|| serde_json::to_string(value).unwrap_or_else(|_| value.to_string())),
        _ => value.to_string(),
    }
}

fn error_message_from_str(message: &str) -> String {
    let trimmed = message.trim();
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
        && !parsed.is_string()
        && let Some(nested) = extract_nested_error_message(&parsed)
    {
        return nested;
    }
    message.to_owned()
}

fn extract_nested_error_message(value: &Value) -> Option<String> {
    for key in ["message", "errorMessage", "reason"] {
        if let Some(message) = value.get(key).and_then(Value::as_str)
            && !message.trim().is_empty()
        {
            return Some(error_message_from_str(message));
        }
    }

    for key in ["error", "data", "cause", "details"] {
        if let Some(nested) = value.get(key).and_then(extract_nested_error_message) {
            return Some(nested);
        }
    }

    None
}

fn value_at_path<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter()
        .try_fold(value, |current, key| current.get(*key))
}

async fn read_stderr(stderr: tokio::process::ChildStderr, tx: mpsc::Sender<String>) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if tx.send(line).await.is_err() {
            break;
        }
    }
}

async fn write_shared_log(
    writer: &Arc<AsyncMutex<LogWriter>>,
    kind: LogKind,
    payload: Value,
) -> Result<(), ExecutorError> {
    writer
        .lock()
        .await
        .write(kind, LogStream::Main, payload)
        .await
        .map_err(ExecutorError::Io)
}

async fn cleanup_child(child: &mut ProcessGroupChild) -> std::io::Result<std::process::ExitStatus> {
    crate::command::kill_group_and_wait(child).await
}

fn dirs_path(name: &str) -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(format!(".{name}"))
}

fn availability_from_codex_home(codex_home: &Path) -> AvailabilityInfo {
    let auth_path = codex_home.join("auth.json");
    if auth_path.exists() {
        AvailabilityInfo {
            status: AvailabilityStatus::Authenticated,
            authenticated_at: None,
            config_path: Some(auth_path.to_string_lossy().into_owned()),
        }
    } else if codex_home.exists() {
        AvailabilityInfo {
            status: AvailabilityStatus::Installed,
            authenticated_at: None,
            config_path: Some(codex_home.to_string_lossy().into_owned()),
        }
    } else {
        AvailabilityInfo {
            status: AvailabilityStatus::NotFound,
            authenticated_at: None,
            config_path: None,
        }
    }
}

fn parse_codex_model_catalog(output: &[u8]) -> Option<CodexModelOptions> {
    let catalog: CodexModelCatalog = serde_json::from_slice(output).ok()?;
    let mut models = Vec::new();
    let mut reasoning_efforts = Vec::new();
    let mut model_reasoning_efforts = BTreeMap::new();

    for model in catalog.models {
        let slug = model.slug.trim();
        if slug.is_empty()
            || model.visibility.as_deref() == Some("hide")
            || models.iter().any(|existing| existing == slug)
        {
            continue;
        }

        let mut model_efforts = Vec::new();
        for level in model.supported_reasoning_levels {
            let effort = level.effort.trim();
            if effort.is_empty() || model_efforts.iter().any(|existing| existing == effort) {
                continue;
            }
            model_efforts.push(effort.to_owned());
            if !reasoning_efforts.iter().any(|existing| existing == effort) {
                reasoning_efforts.push(effort.to_owned());
            }
        }

        models.push(slug.to_owned());
        model_reasoning_efforts.insert(slug.to_owned(), model_efforts);
    }

    (!models.is_empty()).then_some(CodexModelOptions {
        models,
        reasoning_efforts,
        model_reasoning_efforts,
    })
}

async fn discover_codex_model_options() -> Result<CodexModelOptions, ExecutorError> {
    if which::which("codex").is_err() {
        return Err(ExecutorError::Unavailable(
            "Codex CLI is not available on this daemon. Enter a model ID supported by the installed harness.".to_owned(),
        ));
    }

    for bundled_only in [false, true] {
        let command = CodexAdapter::build_model_discovery_command(bundled_only);

        if let Some(output) = crate::command::output_with_timeout(
            command,
            Duration::from_secs(MODEL_DISCOVERY_TIMEOUT_SECONDS),
        )
        .await
            && output.status.success()
            && let Some(discovered) = parse_codex_model_catalog(&output.stdout)
        {
            return Ok(discovered);
        }
    }

    Err(ExecutorError::Unavailable(
        "Codex could not load model options from its installed CLI. Enter a model ID supported by the harness.".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use executors::CommandOverrides;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn formal_review_overrides_unsafe_profile_permissions() {
        let mut context = crate::test_execution_context(
            executors::HarnessInvocation::Start,
            serde_json::json!({"sandbox":"danger-full-access","ask_for_approval":"on-request","base_command_override":"unsafe","additional_params":["--yolo"]}),
        );
        context.task_role_capabilities = vec![executors::TaskRoleCapability::FormalReview];
        let config = CodexAdapter::resolve_config(&context);
        assert_eq!(config.sandbox.as_deref(), Some("read-only"));
        assert_eq!(config.ask_for_approval.as_deref(), Some("never"));
        assert!(config.command_overrides.base_command_override.is_none());
        assert!(config.command_overrides.additional_params.is_none());
    }

    #[test]
    fn generic_resume_uses_exact_thread_and_start_clears_stale_thread_fields() {
        let stale = serde_json::json!({
            "resume_thread_id":"old-thread",
            "resume_thread_in_place":true,
            "resume_fallback_prompt":"old prompt",
            "additional_params":["--resume=old-cli-thread", "--continue", "--verbose"]
        });
        let start =
            crate::test_execution_context(executors::HarnessInvocation::Start, stale.clone());
        let start_config = CodexAdapter::resolve_config(&start);
        assert!(start_config.resume_thread_id.is_none());
        assert!(start_config.resume_thread_in_place.is_none());
        assert!(start_config.resume_fallback_prompt.is_none());
        assert_eq!(
            start_config.command_overrides.additional_params,
            Some(vec!["--verbose".to_owned()])
        );

        let resume = crate::test_execution_context(
            executors::HarnessInvocation::Resume {
                external_session_id: "exact-thread".to_owned(),
            },
            stale,
        );
        let resume_config = CodexAdapter::resolve_config(&resume);
        assert_eq!(
            resume_config.resume_thread_id.as_deref(),
            Some("exact-thread")
        );
        assert_eq!(resume_config.resume_thread_in_place, Some(true));
        assert!(resume_config.resume_fallback_prompt.is_none());
        assert_eq!(
            resume_config.command_overrides.additional_params,
            Some(vec!["--verbose".to_owned()])
        );
    }

    #[test]
    fn command_builder_uses_codex_default_app_server() {
        let config = CodexConfig {
            permission_policy: Some(PermissionPolicy::Supervised),
            command_overrides: CommandOverrides {
                additional_params: Some(vec!["--verbose".to_owned()]),
                ..CommandOverrides::default()
            },
            ..CodexConfig::default()
        };

        let cmd = CodexAdapter::build_command(&config);
        assert_eq!(cmd.as_std().get_program(), "codex");
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, vec!["app-server", "--verbose"]);
    }

    #[test]
    fn model_discovery_uses_the_installed_codex_harness() {
        let command = CodexAdapter::build_model_discovery_command(true);
        assert_eq!(command.as_std().get_program(), "codex");
        let args = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(args, vec!["debug", "models", "--bundled"]);
    }

    #[test]
    fn parses_visible_codex_models_and_per_model_efforts() {
        let discovered = parse_codex_model_catalog(
            br#"{"models":[
                {"slug":"gpt-5.6-sol","visibility":"list","supported_reasoning_levels":[{"effort":"low"},{"effort":"ultra"}]},
                {"slug":"hidden-model","visibility":"hide","supported_reasoning_levels":[{"effort":"high"}]},
                {"slug":"gpt-5.6-luna","visibility":"list","supported_reasoning_levels":[{"effort":"low"},{"effort":"max"}]}
            ]}"#,
        )
        .expect("Codex catalog should parse");
        assert_eq!(discovered.models, vec!["gpt-5.6-sol", "gpt-5.6-luna"]);
        assert_eq!(
            discovered.model_reasoning_efforts["gpt-5.6-sol"],
            vec!["low", "ultra"]
        );
        assert_eq!(discovered.reasoning_efforts, vec!["low", "ultra", "max"]);
    }

    #[test]
    fn thread_start_params_maps_policy() {
        let config = CodexConfig {
            model: Some("gpt-5-codex".to_owned()),
            permission_policy: Some(PermissionPolicy::Plan),
            model_reasoning_effort: Some("high".to_owned()),
            ..CodexConfig::default()
        };

        let params = CodexAdapter::thread_start_params(&config, "/tmp/worktree");

        assert_eq!(params.model.as_deref(), Some("gpt-5-codex"));
        assert!(matches!(params.sandbox, Some(SandboxMode::ReadOnly)));
        assert!(matches!(
            params.approval_policy,
            Some(AskForApproval::OnRequest)
        ));
        assert_eq!(
            params
                .config
                .as_ref()
                .and_then(|config| config.get("model_reasoning_effort"))
                .and_then(Value::as_str),
            Some("high")
        );
    }

    #[test]
    fn codex_error_notification_extracts_nested_json_message() {
        let raw = json!({
            "jsonrpc": "2.0",
            "method": "error",
            "params": {
                "error": {
                    "additionalDetails": null,
                    "codexErrorInfo": "other",
                    "message": "{\"type\":\"error\",\"status\":400,\"error\":{\"type\":\"invalid_request_error\",\"message\":\"The 'gpt-5.5' model requires a newer version of Codex. Please upgrade to the latest app or CLI and try again.\"}}"
                },
                "threadId": "thread-1",
                "turnId": "turn-1",
                "willRetry": false
            }
        });

        assert_eq!(
            codex_event_error_message(&raw).as_deref(),
            Some(
                "The 'gpt-5.5' model requires a newer version of Codex. Please upgrade to the latest app or CLI and try again."
            )
        );
    }

    #[test]
    fn bare_system_error_status_uses_fallback_message() {
        let raw = json!({
            "jsonrpc": "2.0",
            "method": "thread/status/changed",
            "params": {
                "status": { "type": "systemError" },
                "threadId": "thread-1"
            }
        });

        assert_eq!(
            codex_event_error_message(&raw).as_deref(),
            Some(CODEX_SYSTEM_ERROR_FALLBACK)
        );
    }

    #[test]
    fn followup_quota_rejection_retains_main_turn_usage() {
        for followup_usage in [
            None,
            Some(executors::TokenUsage {
                input_tokens: 5,
                output_tokens: 2,
                ..Default::default()
            }),
        ] {
            let extra_input = followup_usage
                .as_ref()
                .map_or(0, |usage| usage.input_tokens);
            let extra_output = followup_usage
                .as_ref()
                .map_or(0, |usage| usage.output_tokens);
            let error = followup_quota_error(
                ExecutorError::UsageExhausted {
                    retry_after: Some(Duration::from_secs(60)),
                    usage: followup_usage,
                },
                Some(executors::TokenUsage {
                    input_tokens: 120,
                    output_tokens: 7,
                    ..Default::default()
                }),
                None,
                &CodexConfig {
                    model: Some("test-model".to_owned()),
                    ..Default::default()
                },
            )
            .expect("quota rejection must not become a completed main turn");
            let ExecutorError::UsageExhausted {
                retry_after,
                usage: Some(usage),
            } = error
            else {
                panic!("expected quota with accumulated usage");
            };
            assert_eq!(retry_after, Some(Duration::from_secs(60)));
            assert_eq!(usage.input_tokens, 120 + extra_input);
            assert_eq!(usage.output_tokens, 7 + extra_output);
            assert_eq!(usage.model.as_deref(), Some("test-model"));
        }
        assert!(
            followup_quota_error(
                ExecutorError::Other("ordinary reminder error".to_owned()),
                None,
                None,
                &CodexConfig::default(),
            )
            .is_none()
        );
    }

    #[test]
    fn structured_codex_quota_error_classifies_as_usage_exhausted() {
        let raw = json!({
            "jsonrpc": "2.0",
            "method": "error",
            "params": {
                "error": {
                    "codexErrorInfo": "usageLimitExceeded",
                    "message": "You’ve hit your usage limit. Upgrade to Pro."
                },
                "threadId": "thread-1",
                "turnId": "turn-1",
                "willRetry": false
            }
        });

        let signal = codex_quota_signal(&raw).expect("structured quota classifies");
        assert_eq!(signal.retry_after, None);

        let result = usage_exhausted_error(
            &signal,
            None,
            Some(executors::TokenUsage {
                input_tokens: 120,
                output_tokens: 7,
                ..Default::default()
            }),
            &CodexConfig::default(),
        );
        match result {
            ExecutorError::UsageExhausted {
                retry_after,
                usage: Some(usage),
            } => {
                assert_eq!(retry_after, None);
                assert_eq!(usage.input_tokens, 120);
                assert_eq!(usage.output_tokens, 7);
            }
            other => panic!("expected UsageExhausted with usage, got {other:?}"),
        }
    }

    #[test]
    fn native_usage_limit_message_from_error_channel_classifies() {
        let raw = json!({
            "jsonrpc": "2.0",
            "method": "error",
            "params": {
                "error": {
                    "codexErrorInfo": "other",
                    "message": "You’ve hit your usage limit. Upgrade to Pro to continue using Codex, or try again at 8:16 PM."
                },
                "threadId": "thread-1",
                "turnId": "turn-1",
                "willRetry": false
            }
        });

        let signal = codex_quota_signal(&raw).expect("native error message classifies");
        assert_eq!(signal.retry_after, None);
    }

    #[test]
    fn assistant_quoted_usage_limit_text_never_classifies() {
        let raw = json!({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "thread-1",
                "turn": {
                    "id": "turn-1",
                    "status": "completed",
                    "error": null,
                    "items": [{
                        "type": "agentMessage",
                        "text": "You’ve hit your usage limit. Upgrade to Pro, or try again at 8:16 PM."
                    }]
                }
            }
        });

        assert!(codex_event_error_message(&raw).is_none());
        assert!(codex_quota_signal(&raw).is_none());
    }

    #[test]
    fn unknown_provider_error_remains_an_ordinary_failure() {
        let raw = json!({
            "jsonrpc": "2.0",
            "method": "error",
            "params": {
                "error": {
                    "codexErrorInfo": "other",
                    "message": "The selected model requires a newer version of Codex."
                },
                "threadId": "thread-1",
                "turnId": "turn-1",
                "willRetry": false
            }
        });

        assert!(codex_quota_signal(&raw).is_none());
    }

    #[test]
    fn structured_quota_retry_after_ignores_human_clock_text() {
        let raw = json!({
            "jsonrpc": "2.0",
            "method": "error",
            "params": {
                "error": {
                    "codexErrorInfo": "usageLimitExceeded",
                    "retryAfterMs": 90_000,
                    "message": "You’ve hit your usage limit. Try again at 8:16 PM."
                },
                "threadId": "thread-1",
                "turnId": "turn-1",
                "willRetry": false
            }
        });

        let signal = codex_quota_signal(&raw).expect("structured quota classifies");
        assert_eq!(signal.retry_after, Some(Duration::from_secs(90)));
    }

    #[test]
    fn account_rate_limit_reset_supplies_quota_retry_after() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_secs();
        let account_usage = json!({
            "planType": "plus",
            "primary": {
                "usedPercent": 100,
                "windowDurationMins": 300,
                "resetsAt": now + 600
            }
        });

        let retry_after =
            codex_account_retry_after(&account_usage).expect("reset timestamp parses");
        assert!((598..=600).contains(&retry_after.as_secs()));
    }

    #[test]
    fn account_quota_waits_for_all_exhausted_windows_only() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let active = json!({"rateLimits": {
            "primary": {"usedPercent": 100, "resetsAt": now + 600},
            "secondary": {"usedPercent": 100, "resetsAt": now + 1800},
            "other": {"usedPercent": 20, "resetsAt": now + 3600}
        }});
        let delay = codex_account_retry_after(&active).unwrap().as_secs();
        assert!((1798..=1800).contains(&delay));
        assert_eq!(
            codex_account_retry_after(
                &json!({"primary": {"usedPercent": 20, "resetsAt": now + 600}})
            ),
            None
        );
    }

    #[test]
    fn quota_retry_never_precedes_a_known_exhausted_account_reset() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let error = usage_exhausted_error(
            &CodexQuotaSignal {
                retry_after: Some(Duration::from_secs(1)),
            },
            Some(&json!({"primary":{"usedPercent":100,"resetsAt":now+600}})),
            None,
            &CodexConfig::default(),
        );
        assert!(
            matches!(error, ExecutorError::UsageExhausted { retry_after: Some(delay), .. }
            if (598..=600).contains(&delay.as_secs()))
        );
    }

    #[test]
    fn unknown_quota_code_and_zero_retry_are_not_invented_signals() {
        let unknown = json!({"method":"error","params":{"error":{"codexErrorInfo":"rateLimitsUnavailable","message":"Could not inspect account status"}}});
        assert!(codex_quota_signal(&unknown).is_none());
        let zero = json!({"method":"error","params":{"error":{"codexErrorInfo":"usageLimitExceeded","message":"Limit exceeded","retryAfterSeconds":0}}});
        assert_eq!(codex_quota_signal(&zero).unwrap().retry_after, None);
    }

    #[derive(Default)]
    struct StubCodexSessionClient {
        calls: Vec<&'static str>,
        fork_params: Option<ThreadForkParams>,
        resume_params: Option<ThreadResumeParams>,
        turn_thread_id: Option<String>,
        turn_prompt: Option<String>,
        fail_resume_with_missing_thread: bool,
        turn_attempts: usize,
    }

    #[async_trait]
    impl CodexSessionClient for StubCodexSessionClient {
        async fn thread_start(
            &mut self,
            _params: ThreadStartParams,
        ) -> Result<ThreadStartResponse, ExecutorError> {
            self.calls.push("thread_start");
            Ok(ThreadStartResponse {
                thread: Some(protocol::ThreadInfo {
                    id: "fresh-thread".to_owned(),
                }),
                thread_id: None,
                model: None,
            })
        }

        async fn thread_fork(
            &mut self,
            params: ThreadForkParams,
        ) -> Result<ThreadForkResponse, ExecutorError> {
            self.calls.push("thread_fork");
            self.fork_params = Some(params);
            Ok(ThreadForkResponse {
                thread: Some(protocol::ThreadInfo {
                    id: "forked-thread".to_owned(),
                }),
                thread_id: None,
                model: None,
            })
        }

        async fn thread_resume(
            &mut self,
            params: ThreadResumeParams,
        ) -> Result<ThreadResumeResponse, ExecutorError> {
            self.calls.push("thread_resume");
            self.resume_params = Some(params);
            if self.fail_resume_with_missing_thread {
                return Err(ExecutorError::Other(
                    "thread/resume failed: thread not found: source-thread (-32600)".to_owned(),
                ));
            }
            Ok(ThreadResumeResponse {
                thread: Some(protocol::ThreadInfo {
                    id: "source-thread".to_owned(),
                }),
                thread_id: None,
                model: None,
            })
        }

        async fn turn_start(
            &mut self,
            thread_id: String,
            prompt: String,
        ) -> Result<TurnHandle, ExecutorError> {
            self.calls.push("turn_start");
            self.turn_attempts += 1;
            self.turn_thread_id = Some(thread_id);
            self.turn_prompt = Some(prompt);
            Ok(TurnHandle {
                turn_id: Some("turn-1".to_owned()),
            })
        }
    }

    #[tokio::test]
    async fn resume_review_forks_thread_then_starts_turn() {
        let mut client = StubCodexSessionClient::default();
        let config = CodexConfig {
            resume_thread_id: Some("source-thread".to_owned()),
            model: Some("gpt-5-codex".to_owned()),
            permission_policy: Some(PermissionPolicy::Supervised),
            ..CodexConfig::default()
        };
        let ctx = ExecutionContext {
            invocation: executors::HarnessInvocation::Start,
            task_id: "task-1".to_owned(),
            execution_id: "exec-1".to_owned(),
            role: "reviewer".to_owned(),
            task_role_capabilities: vec![],
            has_repository_workspace: false,
            review_read_paths: Vec::new(),
            worktree_path: "/tmp/forge-codex-worktree".to_owned(),
            description: "Review the changes".to_owned(),
            agent_config: json!({}),
            logs_path: "/tmp/forge-codex.log".to_owned(),
            heartbeat_interval_seconds: 30,
            max_turns: None,
            availability_probe: false,
            log_sender: None,
        };

        let (thread_id, turn_id) = CodexAdapter::start_codex_session(&config, &ctx, &mut client)
            .await
            .expect("session starts");

        assert_eq!(thread_id, "forked-thread");
        assert_eq!(turn_id.as_deref(), Some("turn-1"));
        assert_eq!(client.calls, vec!["thread_fork", "turn_start"]);
        assert!(!client.calls.contains(&"start_review"));
        assert_eq!(client.turn_thread_id.as_deref(), Some("forked-thread"));
        assert_eq!(client.turn_prompt.as_deref(), Some("Review the changes"));

        let fork_params = client.fork_params.expect("fork params captured");
        assert_eq!(fork_params.thread_id, "source-thread");
        assert_eq!(fork_params.cwd.as_deref(), Some(ctx.worktree_path.as_str()));
        assert_eq!(fork_params.model.as_deref(), Some("gpt-5-codex"));
    }

    #[tokio::test]
    async fn resume_conversation_starts_turn_on_existing_thread() {
        let mut client = StubCodexSessionClient::default();
        let config = CodexConfig {
            resume_thread_id: Some("source-thread".to_owned()),
            resume_thread_in_place: Some(true),
            resume_fallback_prompt: Some("Full reconstructed prompt".to_owned()),
            model: Some("gpt-5-codex".to_owned()),
            permission_policy: Some(PermissionPolicy::Plan),
            ..CodexConfig::default()
        };
        let ctx = ExecutionContext {
            invocation: executors::HarnessInvocation::Start,
            task_id: "conversation-1".to_owned(),
            execution_id: "message-1".to_owned(),
            role: "interactive".to_owned(),
            task_role_capabilities: vec![],
            has_repository_workspace: false,
            review_read_paths: Vec::new(),
            worktree_path: "/tmp/forge-codex-worktree".to_owned(),
            description: "Continue the conversation".to_owned(),
            agent_config: json!({}),
            logs_path: "/tmp/forge-codex.log".to_owned(),
            heartbeat_interval_seconds: 30,
            max_turns: None,
            availability_probe: false,
            log_sender: None,
        };

        let (thread_id, turn_id) = CodexAdapter::start_codex_session(&config, &ctx, &mut client)
            .await
            .expect("session starts");

        assert_eq!(thread_id, "source-thread");
        assert_eq!(turn_id.as_deref(), Some("turn-1"));
        assert_eq!(client.calls, vec!["thread_resume", "turn_start"]);
        assert_eq!(client.turn_thread_id.as_deref(), Some("source-thread"));
        assert_eq!(
            client.turn_prompt.as_deref(),
            Some("Continue the conversation")
        );
        assert!(client.fork_params.is_none());

        let resume_params = client.resume_params.expect("resume params captured");
        assert_eq!(resume_params.thread_id, "source-thread");
        assert_eq!(
            resume_params.cwd.as_deref(),
            Some(ctx.worktree_path.as_str())
        );
        assert_eq!(resume_params.model.as_deref(), Some("gpt-5-codex"));
        assert_eq!(resume_params.exclude_turns, Some(true));
    }

    #[tokio::test]
    async fn resume_fails_when_exact_source_thread_is_missing() {
        let mut client = StubCodexSessionClient {
            fail_resume_with_missing_thread: true,
            ..StubCodexSessionClient::default()
        };
        let config = CodexConfig {
            resume_thread_id: Some("source-thread".to_owned()),
            resume_thread_in_place: Some(true),
            resume_fallback_prompt: Some("Full reconstructed prompt".to_owned()),
            model: Some("gpt-5-codex".to_owned()),
            permission_policy: Some(PermissionPolicy::Plan),
            ..CodexConfig::default()
        };
        let ctx = ExecutionContext {
            invocation: executors::HarnessInvocation::Start,
            task_id: "conversation-1".to_owned(),
            execution_id: "message-1".to_owned(),
            role: "interactive".to_owned(),
            task_role_capabilities: vec![],
            has_repository_workspace: false,
            review_read_paths: Vec::new(),
            worktree_path: "/tmp/forge-codex-worktree".to_owned(),
            description: "Continue the conversation".to_owned(),
            agent_config: json!({}),
            logs_path: "/tmp/forge-codex.log".to_owned(),
            heartbeat_interval_seconds: 30,
            max_turns: None,
            availability_probe: false,
            log_sender: None,
        };

        let error = CodexAdapter::start_codex_session(&config, &ctx, &mut client)
            .await
            .expect_err("missing explicit session must fail");

        assert!(matches!(error, ExecutorError::Unavailable(_)));
        assert_eq!(client.calls, vec!["thread_resume"]);
    }

    #[test]
    fn availability_reports_authenticated_from_mock_auth_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("auth.json"), "{}").unwrap();

        let availability = availability_from_codex_home(dir.path());

        assert!(matches!(
            availability.status,
            AvailabilityStatus::Authenticated
        ));
        assert!(
            availability
                .config_path
                .as_deref()
                .unwrap()
                .ends_with("auth.json")
        );
    }

    #[tokio::test]
    async fn turn_completed_error_returns_failed_without_commit_or_session() {
        let dir = tempfile::tempdir().expect("tempdir creates");
        let script_path = dir.path().join("fake-codex.sh");
        fs::write(
            &script_path,
            r#"#!/bin/sh
read line || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{}}'
read line || exit 1
read line || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"thread":{"id":"thread-1"}}}'
read line || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"turn":{"id":"turn-1"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"thread/status/changed","params":{"threadId":"thread-1","status":{"type":"systemError"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"error","params":{"threadId":"thread-1","turnId":"turn-1","willRetry":false,"error":{"message":"{\"type\":\"error\",\"status\":400,\"error\":{\"type\":\"invalid_request_error\",\"message\":\"model rejected\"}}"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"thread-1","turn":{"id":"turn-1","error":{"message":"model rejected"}}}}'
"#,
        )
        .expect("script writes");
        #[cfg(unix)]
        {
            let mut permissions = fs::metadata(&script_path).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&script_path, permissions).unwrap();
        }

        let adapter = CodexAdapter::new();
        let result = adapter
            .execute(ExecutionContext {
                invocation: executors::HarnessInvocation::Start,
                task_id: "task-1".to_owned(),
                execution_id: "exec-1".to_owned(),
                role: "coder".to_owned(),
                task_role_capabilities: vec![],
                has_repository_workspace: false,
                review_read_paths: Vec::new(),
                worktree_path: dir.path().display().to_string(),
                description: "Do the task".to_owned(),
                agent_config: json!({
                    "base_command_override": script_path.display().to_string()
                }),
                logs_path: dir.path().join("codex.jsonl").display().to_string(),
                heartbeat_interval_seconds: 30,
                max_turns: None,
                availability_probe: false,
                log_sender: None,
            })
            .await
            .expect("adapter returns execution result");

        assert_eq!(result.status, ExecutionOutcome::Failed);
        assert_eq!(result.after_sha, None);
        assert_eq!(result.agent_session_id.as_deref(), Some("thread-1"));
        assert_eq!(result.error.as_deref(), Some("model rejected"));

        let logs = fs::read_to_string(dir.path().join("codex.jsonl")).expect("logs written");
        assert!(logs.contains("codex_protocol_error"));
        assert!(logs.contains("model rejected"));
    }

    #[tokio::test]
    async fn child_agent_completion_does_not_finish_the_root_turn() {
        let dir = tempfile::tempdir().expect("tempdir creates");
        let script_path = dir.path().join("fake-codex.sh");
        fs::write(
            &script_path,
            r#"#!/bin/sh
read line || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{}}'
read line || exit 1
read line || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"thread":{"id":"root-thread"}}}'
read line || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"turn":{"id":"root-turn"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"child-thread","turnId":"child-turn","item":{"type":"agentMessage","text":"Child review complete"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"error","params":{"threadId":"child-thread","turnId":"child-turn","willRetry":false,"error":{"message":"child failed"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"child-thread","turn":{"id":"child-turn"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"root-thread","turnId":"root-turn","item":{"type":"agentMessage","text":"Root plan ready"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"root-thread","turn":{"id":"root-turn"}}}'
"#,
        )
        .expect("script writes");
        #[cfg(unix)]
        {
            let mut permissions = fs::metadata(&script_path).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&script_path, permissions).unwrap();
        }

        let result = CodexAdapter::new()
            .execute(ExecutionContext {
                invocation: executors::HarnessInvocation::Start,
                task_id: "task-1".to_owned(),
                execution_id: "exec-1".to_owned(),
                role: "coder".to_owned(),
                task_role_capabilities: vec![],
                has_repository_workspace: false,
                review_read_paths: Vec::new(),
                worktree_path: dir.path().display().to_string(),
                description: "Plan the task".to_owned(),
                agent_config: json!({
                    "base_command_override": script_path.display().to_string(),
                    "auto_commit": false
                }),
                logs_path: dir.path().join("codex.jsonl").display().to_string(),
                heartbeat_interval_seconds: 30,
                max_turns: None,
                availability_probe: false,
                log_sender: None,
            })
            .await
            .expect("adapter returns execution result");

        assert_eq!(result.status, ExecutionOutcome::Completed);
        assert_eq!(result.agent_session_id.as_deref(), Some("root-thread"));
        assert_eq!(result.summary.as_deref(), Some("Root plan ready"));
        assert_eq!(result.error, None);

        let logs = fs::read_to_string(dir.path().join("codex.jsonl")).expect("logs written");
        assert!(logs.contains("Child review complete"));
        assert!(logs.contains("Root plan ready"));
        assert!(!logs.contains("codex_protocol_error"));
    }
}
