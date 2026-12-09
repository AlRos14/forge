use async_trait::async_trait;
use executors::{
    AvailabilityInfo, AvailabilityStatus, CursorConfig, DiscoverContext, DiscoveredOptions,
    ExecutionContext, ExecutionOutcome, ExecutionResult, ExecutorError, ExecutorKind,
    HarnessAdapter, LogKind, LogStream, LogWriter, PermissionPolicy, ProcessGroupChild,
    ProjectCopilotMcp,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::process::{ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime};
use tempfile::{Builder as TempfileBuilder, NamedTempFile, TempDir};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

const DEFAULT_MAX_OUTPUT_BYTES: u64 = 10 * 1024 * 1024;
const MAX_SUMMARY_CHARS: usize = 500;
const STATUS_TIMEOUT_SECONDS: u64 = 2;
const LIST_MODELS_TIMEOUT_SECONDS: u64 = 10;
const MAX_DIRECT_PROMPT_BYTES: usize = 32 * 1024;
const CONTROL_DIR_PREFIX: &str = "forge-cursor-control-";
const STALE_CONTROL_DIR_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const USAGE_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const CURSOR_COPILOT_MCP_SERVER: &str = "forge_project";
const PROJECT_COPILOT_TOKEN_ENV: &str = "FORGE_COPILOT_MCP_TOKEN";

pub struct CursorAdapter {
    processes: Arc<Mutex<HashMap<String, RunningProcess>>>,
    usage_cache: Arc<AsyncMutex<HashMap<CursorUsageContextKey, CachedAccountUsage>>>,
}

/// Cache identity for a Cursor `/usage` probe. This is deliberately an
/// effective query-configuration key, not the durable domain account key.
/// Keeping the configured and resolved executable, arguments, and environment
/// in the key prevents one adapter instance from reusing an observation from
/// another wrapper or credential context.
#[derive(Debug, Clone, Eq, Hash, PartialEq)]
struct CursorUsageContextKey {
    configured_program: Option<String>,
    resolved_program: String,
    additional_params: Vec<String>,
    environment_digest: [u8; 32],
}

impl CursorUsageContextKey {
    fn from_config(config: &CursorConfig) -> Self {
        let mut environment = config
            .command_overrides
            .env
            .clone()
            .unwrap_or_default()
            .into_iter()
            .collect::<Vec<_>>();
        environment.sort_unstable();
        let mut environment_hasher = Sha256::new();
        for (key, value) in environment {
            environment_hasher.update(key.as_bytes());
            environment_hasher.update([0]);
            environment_hasher.update(value.as_bytes());
            environment_hasher.update([0]);
        }

        Self {
            configured_program: config.command_overrides.base_command_override.clone(),
            resolved_program: resolve_usage_program(config),
            additional_params: config
                .command_overrides
                .additional_params
                .clone()
                .unwrap_or_default(),
            environment_digest: environment_hasher.finalize().into(),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedAccountUsage {
    captured_at: std::time::Instant,
    value: Value,
}

struct RuntimePromptFile {
    file: NamedTempFile,
    root: TempDir,
}

struct CursorProjectCopilotRuntime {
    root: TempDir,
    global_config_dir: std::path::PathBuf,
}

impl CursorProjectCopilotRuntime {
    fn root(&self) -> &Path {
        self.root.path()
    }
}

impl RuntimePromptFile {
    fn path(&self) -> &Path {
        self.file.path()
    }

    fn workspace_root(&self) -> &Path {
        self.root.path()
    }

    fn instruction(&self) -> String {
        format!(
            "Follow the instructions in the external file `{}` exactly. Do not commit, edit, or delete that control file.",
            self.path().display()
        )
    }
}

#[derive(Clone)]
struct RunningProcess {
    child: Arc<AsyncMutex<ProcessGroupChild>>,
    cancel: CancellationToken,
}

struct CursorStreamResult {
    cancelled: bool,
    agent_session_id: Option<String>,
    summary: Option<String>,
    error: Option<String>,
    stderr_tail: String,
    usage: Option<executors::TokenUsage>,
}

impl CursorAdapter {
    pub fn new() -> Self {
        Self {
            processes: Arc::new(Mutex::new(HashMap::new())),
            usage_cache: Arc::new(AsyncMutex::new(HashMap::new())),
        }
    }

    async fn cached_account_usage(&self, config: &CursorConfig) -> Option<Value> {
        cached_usage_lookup(
            &self.usage_cache,
            CursorUsageContextKey::from_config(config),
            || query_account_usage(config),
        )
        .await
    }

    fn resolve_config(ctx: &ExecutionContext) -> CursorConfig {
        let mut config: CursorConfig =
            serde_json::from_value(ctx.agent_config.clone()).unwrap_or_default();
        crate::command::clear_session_arguments(
            &mut config.command_overrides,
            &["--resume", "--session"],
            &["--continue"],
        );
        config.resume_session_id = ctx.invocation.external_session_id().map(str::to_owned);
        config
    }

    fn write_runtime_prompt(
        worktree_path: &str,
        execution_id: &str,
        prompt: &str,
    ) -> Result<RuntimePromptFile, ExecutorError> {
        let worktree = fs::canonicalize(worktree_path).map_err(|error| {
            ExecutorError::Other(format!("failed to resolve Cursor worktree: {error}"))
        })?;
        let safe_execution_id = execution_id
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                    character
                } else {
                    '_'
                }
            })
            .collect::<String>();

        let control_parent = std::env::temp_dir();
        cleanup_stale_control_dirs_at(&control_parent, SystemTime::now()).map_err(|error| {
            ExecutorError::Other(format!(
                "failed to clean stale Cursor control files: {error}"
            ))
        })?;
        let root = TempfileBuilder::new()
            .prefix(&format!("{CONTROL_DIR_PREFIX}{safe_execution_id}-"))
            .tempdir_in(&control_parent)
            .map_err(|error| {
                ExecutorError::Other(format!(
                    "failed to create Cursor runtime directory: {error}"
                ))
            })?;
        let control_root = fs::canonicalize(root.path()).map_err(|error| {
            ExecutorError::Other(format!(
                "failed to resolve Cursor runtime directory: {error}"
            ))
        })?;
        if control_root.starts_with(&worktree) || worktree.starts_with(&control_root) {
            return Err(ExecutorError::Other(
                "Cursor control storage overlaps the repository worktree".to_owned(),
            ));
        }

        let mut file = NamedTempFile::new_in(root.path()).map_err(|error| {
            ExecutorError::Other(format!("failed to create Cursor runtime prompt: {error}"))
        })?;
        file.write_all(prompt.as_bytes()).map_err(|error| {
            ExecutorError::Other(format!("failed to write Cursor runtime prompt: {error}"))
        })?;
        file.as_file_mut().flush().map_err(|error| {
            ExecutorError::Other(format!("failed to flush Cursor runtime prompt: {error}"))
        })?;
        set_private_runtime_permissions(&root, &file)?;
        Ok(RuntimePromptFile { file, root })
    }

    fn build_command(
        config: &CursorConfig,
        additional_workspace: Option<&Path>,
    ) -> tokio::process::Command {
        let mut adapter_args = vec![
            "-p".to_owned(),
            "--output-format".to_owned(),
            "stream-json".to_owned(),
        ];

        if should_force(config) {
            adapter_args.push("--force".to_owned());
        }

        if let Some(model) = &config.model {
            adapter_args.push("--model".to_owned());
            adapter_args.push(model.clone());
        }

        if let Some(session_id) = &config.resume_session_id {
            adapter_args.push("--resume".to_owned());
            adapter_args.push(session_id.clone());
        }

        if let Some(additional_workspace) = additional_workspace {
            adapter_args.push("--add-dir".to_owned());
            adapter_args.push(additional_workspace.to_string_lossy().into_owned());
        }

        let builder = crate::command::CommandBuilder::new("cursor-agent")
            .adapter_args(adapter_args)
            .overrides(&config.command_overrides);

        let mut cmd = builder.build();
        cmd.kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("NO_COLOR", "1");
        cmd
    }

    fn build_project_copilot_command(config: &CursorConfig) -> tokio::process::Command {
        let mut safe_config = config.clone();
        // The per-run allowlist enables only the exact MCP tools. Never inherit
        // `force` (Cursor's unrestricted approval mode) into management runs.
        safe_config.force = Some(false);
        safe_config.permission_policy = Some(PermissionPolicy::Supervised);
        Self::build_command(&safe_config, None)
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

async fn cached_usage_lookup<F, Fut>(
    cache: &AsyncMutex<HashMap<CursorUsageContextKey, CachedAccountUsage>>,
    key: CursorUsageContextKey,
    query: F,
) -> Option<Value>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Value, ExecutorError>>,
{
    if let Some(cached) = cache.lock().await.get(&key).cloned()
        && cached.captured_at.elapsed() < USAGE_CACHE_TTL
    {
        return Some(cached.value);
    }

    let value = query().await.ok()?;
    cache.lock().await.insert(
        key,
        CachedAccountUsage {
            captured_at: std::time::Instant::now(),
            value: value.clone(),
        },
    );
    Some(value)
}

fn cleanup_stale_control_dirs_at(parent: &Path, now: SystemTime) -> std::io::Result<()> {
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        // Concurrent Executions own and remove their control directories, so
        // an entry may vanish between listing and inspection or removal.
        ignore_not_found(cleanup_stale_control_dir(entry, now))?;
    }
    Ok(())
}

fn cleanup_stale_control_dir(
    entry: std::io::Result<fs::DirEntry>,
    now: SystemTime,
) -> std::io::Result<()> {
    let entry = entry?;
    let name = entry.file_name();
    let name = name.to_string_lossy();
    if !name.starts_with(CONTROL_DIR_PREFIX) || !entry.file_type()?.is_dir() {
        return Ok(());
    }
    let modified = entry.metadata()?.modified().unwrap_or(now);
    let stale = now
        .duration_since(modified)
        .unwrap_or_default()
        .gt(&STALE_CONTROL_DIR_TTL);
    if stale {
        fs::remove_dir_all(entry.path())?;
    }
    Ok(())
}

fn ignore_not_found(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn set_private_runtime_permissions(
    root: &TempDir,
    file: &NamedTempFile,
) -> Result<(), ExecutorError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).map_err(|error| {
            ExecutorError::Other(format!(
                "failed to protect Cursor runtime directory: {error}"
            ))
        })?;
        fs::set_permissions(file.path(), fs::Permissions::from_mode(0o600)).map_err(|error| {
            ExecutorError::Other(format!("failed to protect Cursor runtime prompt: {error}"))
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = (root, file);
    }
    Ok(())
}

impl Default for CursorAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl HarnessAdapter for CursorAdapter {
    fn supports_project_copilot(&self) -> bool {
        true
    }
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Cursor
    }

    fn check_availability(&self) -> AvailabilityInfo {
        detect_cursor_availability()
    }

    fn detect(&self, config: &Value) -> AvailabilityInfo {
        let Ok(config) = serde_json::from_value::<CursorConfig>(config.clone()) else {
            return AvailabilityInfo {
                status: AvailabilityStatus::NotFound,
                authenticated_at: None,
                config_path: None,
            };
        };
        let command = crate::command::CommandBuilder::new("cursor-agent")
            .overrides(&config.command_overrides);
        let Some(executable) = command.resolve_executable() else {
            return AvailabilityInfo {
                status: AvailabilityStatus::NotFound,
                authenticated_at: None,
                config_path: None,
            };
        };

        let configured_api_key = config
            .command_overrides
            .env
            .as_ref()
            .and_then(|env| env.get("CURSOR_API_KEY"))
            .is_some_and(|value| !value.trim().is_empty());
        let ambient_api_key = std::env::var("CURSOR_API_KEY")
            .ok()
            .is_some_and(|value| !value.trim().is_empty());
        AvailabilityInfo {
            status: if configured_api_key || ambient_api_key {
                AvailabilityStatus::Authenticated
            } else {
                AvailabilityStatus::Installed
            },
            authenticated_at: None,
            config_path: Some(executable.to_string_lossy().into_owned()),
        }
    }

    fn normalize_config(
        &self,
        config: &Value,
        overrides: &executors::ExecutionOverrides,
    ) -> Result<Value, ExecutorError> {
        executors::normalize_harness_config::<CursorConfig>(self.kind(), config, overrides)
    }

    fn capabilities(&self, _config: &Value) -> executors::HarnessCapabilities {
        use executors::CapabilitySupport as S;
        crate::C {
            resume: S::Native,
            cancel: S::Emulated,
            structured_events: S::Native,
            usage_reporting: S::Native,
            account_usage_observation: S::Emulated,
            model_selection: S::Native,
            reasoning_controls: S::Unsupported,
            approval_policy: S::Native,
            sandbox_controls: S::Unsupported,
            planning: S::Unsupported,
            review_mode: S::Unsupported,
            fork: S::Unsupported,
            steer: S::Unknown,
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
        let force = config
            .get("force")
            .and_then(Value::as_bool)
            .unwrap_or(permission != "plan");
        let isolation = if force { "force" } else { "propose_only" };
        executors::HarnessPolicyInterpretation {
            permission_policy: permission.to_owned(),
            isolation_posture: isolation.to_owned(),
        }
    }

    fn executable_name(&self) -> Option<String> {
        Some("cursor-agent".to_owned())
    }

    async fn observe_usage(
        &self,
        config: &Value,
        cancel: CancellationToken,
    ) -> Result<Option<executors::UsageObservation>, ExecutorError> {
        let config = serde_json::from_value::<CursorConfig>(config.clone()).map_err(|error| {
            ExecutorError::Other(format!("invalid Cursor usage config: {error}"))
        })?;
        let value = query_account_usage_with_cancel(&config, cancel).await?;
        Ok(Some(executors::UsageObservation {
            value,
            source: Some("cursor_poll".to_owned()),
        }))
    }

    async fn discover_options(
        &self,
        _ctx: DiscoverContext,
    ) -> Result<DiscoveredOptions, ExecutorError> {
        let (models, warning) = match discover_cursor_models().await {
            Ok(models) => (models, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        Ok(DiscoveredOptions {
            models,
            permission_policies: vec!["auto".into(), "supervised".into(), "plan".into()],
            cli_specific: serde_json::json!({
                "output_formats": ["text", "json", "stream-json"],
            }),
            warning,
        })
    }

    async fn execute(&self, ctx: ExecutionContext) -> Result<ExecutionResult, ExecutorError> {
        let config = Self::resolve_config(&ctx);
        let project_copilot = ctx.role == "project_copilot";
        let copilot_mcp = if project_copilot {
            Some(validate_project_copilot_config(&config)?.clone())
        } else {
            None
        };
        let prompt = if let Some(template) = &config.prompt_template {
            format!("{template}\n\n{}", ctx.description)
        } else {
            ctx.description.clone()
        };

        let copilot_runtime = if let Some(mcp) = copilot_mcp.as_ref() {
            Some(create_cursor_project_copilot_runtime(mcp)?)
        } else {
            None
        };
        if project_copilot {
            ensure_cursor_project_copilot_cli_supported().await?;
        }
        let runtime_prompt = if !project_copilot && prompt.len() > MAX_DIRECT_PROMPT_BYTES {
            Some(Self::write_runtime_prompt(
                &ctx.worktree_path,
                &ctx.execution_id,
                &prompt,
            )?)
        } else {
            None
        };
        let mut command = if project_copilot {
            Self::build_project_copilot_command(&config)
        } else {
            Self::build_command(
                &config,
                runtime_prompt
                    .as_ref()
                    .map(RuntimePromptFile::workspace_root),
            )
        };
        command.arg(
            runtime_prompt
                .as_ref()
                .map(RuntimePromptFile::instruction)
                .unwrap_or_else(|| prompt.clone()),
        );
        if let Some(runtime) = &copilot_runtime {
            command
                .current_dir(runtime.root())
                .env("CURSOR_CONFIG_DIR", &runtime.global_config_dir);
        } else {
            command.current_dir(&ctx.worktree_path);
        }
        let mut child = ProcessGroupChild::spawn(&mut command)?;

        let stdout = match child.inner().stdout.take() {
            Some(stdout) => stdout,
            None => {
                let cleanup = crate::command::kill_group_and_wait(&mut child).await;
                return Err(ExecutorError::Other(format!(
                    "failed to capture cursor stdout{}",
                    cleanup
                        .err()
                        .map(|error| format!("; process-group cleanup failed: {error}"))
                        .unwrap_or_default()
                )));
            }
        };
        let stderr = match child.inner().stderr.take() {
            Some(stderr) => stderr,
            None => {
                let cleanup = crate::command::kill_group_and_wait(&mut child).await;
                return Err(ExecutorError::Other(format!(
                    "failed to capture cursor stderr{}",
                    cleanup
                        .err()
                        .map(|error| format!("; process-group cleanup failed: {error}"))
                        .unwrap_or_default()
                )));
            }
        };

        let child = Arc::new(AsyncMutex::new(child));
        let mut group_kill_guard = crate::command::GroupKillOnDrop::new(child.clone());
        let cancel = CancellationToken::new();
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
                    "Cursor process registration failed ({registration_error}); child termination failed ({cleanup_error})"
                )));
            }
            group_kill_guard.disarm();
            return Err(registration_error);
        }

        let mut writer = LogWriter::new(
            &ctx.logs_path,
            ctx.execution_id.clone(),
            DEFAULT_MAX_OUTPUT_BYTES,
        );
        if let Some(sender) = ctx.log_sender.clone() {
            writer.set_log_sender(sender);
        }
        writer
            .write(
                LogKind::System,
                LogStream::Main,
                serde_json::json!({
                    "type": "cursor_adapter_started",
                    "worktree_path": ctx.worktree_path,
                    "model": config.model.as_deref(),
                    "prompt_bytes": prompt.len(),
                    "force": should_force(&config),
                }),
            )
            .await?;

        let stream_result = stream_child_output(stdout, stderr, &mut writer, cancel.clone()).await;
        let status = {
            let mut child = child.lock().await;
            crate::command::kill_group_and_wait(&mut child).await?
        };
        group_kill_guard.disarm();
        self.remove_process(&ctx.execution_id)?;

        let stream = stream_result?;
        if stream.cancelled {
            return Ok(ExecutionResult {
                status: ExecutionOutcome::Cancelled,
                after_sha: None,
                agent_session_id: stream.agent_session_id,
                summary: stream.summary,
                error: None,
                usage: stream.usage,
                ..Default::default()
            });
        }

        if let Some(error) = stream.error {
            return Ok(ExecutionResult {
                status: ExecutionOutcome::Failed,
                after_sha: None,
                agent_session_id: stream.agent_session_id,
                summary: stream.summary,
                error: Some(error),
                usage: stream.usage,
                ..Default::default()
            });
        }

        if !status.success() {
            return Ok(ExecutionResult {
                status: ExecutionOutcome::Failed,
                after_sha: None,
                agent_session_id: stream.agent_session_id,
                summary: stream.summary,
                error: Some(cursor_run_error(status, &stream.stderr_tail)),
                usage: stream.usage,
                ..Default::default()
            });
        }

        crate::require_exact_resumed_session(
            "Cursor",
            config.resume_session_id.as_deref(),
            stream.agent_session_id.as_deref(),
        )?;

        let group_worktrees =
            executors::workspace_group_writable_paths(Path::new(&ctx.worktree_path));
        let after_sha = if ctx.has_repository_workspace
            && let Some(worktrees) = group_worktrees.as_ref()
        {
            let subject = crate::commit::build_commit_subject(Some(&ctx.description), &ctx.task_id);
            for worktree in worktrees {
                if let Err(error) =
                    crate::commit::commit_worktree_changes(worktree, &subject, &ctx.agent_config)
                        .await
                {
                    return Ok(ExecutionResult {
                        status: ExecutionOutcome::Failed,
                        after_sha: None,
                        agent_session_id: stream.agent_session_id,
                        summary: stream.summary,
                        error: Some(error.to_string()),
                        usage: stream.usage,
                        ..Default::default()
                    });
                }
            }
            None
        } else if ctx.has_repository_workspace
            && group_worktrees.is_none()
            && let Ok(false) = git::is_worktree_clean(Path::new(&ctx.worktree_path)).await
        {
            let subject = crate::commit::build_commit_subject(Some(&ctx.description), &ctx.task_id);
            crate::commit::commit_worktree_changes(
                Path::new(&ctx.worktree_path),
                &subject,
                &ctx.agent_config,
            )
            .await
            .unwrap_or(None)
        } else {
            None
        };
        let after_sha = if group_worktrees.is_some() {
            None
        } else if ctx.has_repository_workspace {
            match after_sha {
                Some(sha) => Some(sha),
                None => git::get_current_sha(Path::new(&ctx.worktree_path))
                    .await
                    .ok(),
            }
        } else {
            None
        };

        let account_usage = self.cached_account_usage(&config).await;
        Ok(ExecutionResult {
            status: ExecutionOutcome::Completed,
            after_sha,
            agent_session_id: stream.agent_session_id,
            summary: stream.summary,
            error: None,
            usage: stream.usage,
            account_usage,
            ..Default::default()
        })
    }

    async fn cancel(&self, execution_id: &str) -> Result<(), ExecutorError> {
        let running = {
            self.processes
                .lock()
                .map_err(|_| ExecutorError::Other("process map lock poisoned".to_owned()))?
                .get(execution_id)
                .cloned()
        };

        if let Some(running) = running {
            running.cancel.cancel();
            let mut child = running.child.lock().await;
            crate::command::kill_group_and_wait(&mut child).await?;
        }

        Ok(())
    }
}

/// Read Cursor quota through its native interactive `/usage` command without
/// starting a model turn. The result is explicitly a polling observation; it
/// is not advertised as a native streaming capability.
pub async fn query_account_usage(config: &CursorConfig) -> Result<Value, ExecutorError> {
    query_account_usage_with_cancel(config, CancellationToken::new()).await
}

fn resolve_usage_program(config: &CursorConfig) -> String {
    let builder =
        crate::command::CommandBuilder::new("cursor-agent").overrides(&config.command_overrides);
    builder
        .resolve_executable()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| {
            config
                .command_overrides
                .base_command_override
                .clone()
                .unwrap_or_else(|| "cursor-agent".to_owned())
        })
}

/// Cancellable one-shot query used by explicit account-usage observation. This
/// query is not scheduled from active Executions because the PTY wrapper can
/// create a process outside the wrapper's group, which cannot satisfy the
/// Execution retirement guarantee.
pub async fn query_account_usage_with_cancel(
    config: &CursorConfig,
    cancel: CancellationToken,
) -> Result<Value, ExecutorError> {
    let program = resolve_usage_program(config);
    let extra_args = config
        .command_overrides
        .additional_params
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|arg| sh_single_quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let shell = if extra_args.is_empty() {
        format!("stty cols 100 rows 40; exec {}", sh_single_quote(&program))
    } else {
        format!(
            "stty cols 100 rows 40; exec {} {extra_args}",
            sh_single_quote(&program)
        )
    };
    let mut command = tokio::process::Command::new("script");
    command
        .args(["-qec", &shell, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("NO_COLOR", "1")
        .kill_on_drop(true);
    if let Some(env) = &config.command_overrides.env {
        for (key, value) in env {
            command.env(key, value);
        }
    }
    let mut child = command.spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| ExecutorError::Other("Cursor usage PTY has no stdin".to_owned()))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| ExecutorError::Other("Cursor usage PTY has no stdout".to_owned()))?;
    let mut output = Vec::new();
    read_until(
        &mut stdout,
        &mut output,
        Duration::from_secs(10),
        |text| text.contains("Ready"),
        &cancel,
    )
    .await
    .map_err(|error| ExecutorError::Other(format!("Cursor did not become ready: {error}")))?;
    write_or_cancel(&mut stdin, b"/usage\r", &cancel).await?;
    sleep_or_cancel(Duration::from_millis(500), &cancel).await?;
    write_or_cancel(&mut stdin, b"\r", &cancel).await?;
    read_until(
        &mut stdout,
        &mut output,
        Duration::from_secs(20),
        |text| {
            text.contains("Monthly plan and on-demand usage") && text.contains("View in dashboard")
        },
        &cancel,
    )
    .await
    .map_err(|error| ExecutorError::Other(format!("Cursor /usage did not load: {error}")))?;
    write_or_cancel(&mut stdin, b"\x1b", &cancel).await?;
    sleep_or_cancel(Duration::from_millis(250), &cancel).await?;
    write_or_cancel(&mut stdin, b"/quit\r", &cancel).await?;
    sleep_or_cancel(Duration::from_millis(250), &cancel).await?;
    write_or_cancel(&mut stdin, b"\r", &cancel).await?;
    drop(stdin);
    tokio::select! {
        _ = cancel.cancelled() => {
            return Err(ExecutorError::Other("Cursor usage probe cancelled".to_owned()));
        }
        result = timeout(Duration::from_secs(3), stdout.read_to_end(&mut output)) => {
            result
                .map_err(|_| ExecutorError::Other("Cursor /usage output timed out".to_owned()))??;
        }
    }
    tokio::select! {
        _ = cancel.cancelled() => {
            return Err(ExecutorError::Other("Cursor usage probe cancelled".to_owned()));
        }
        result = timeout(Duration::from_secs(5), child.wait()) => {
            result
                .map_err(|_| ExecutorError::Other("Cursor /usage timed out".to_owned()))??;
        }
    }
    parse_cursor_usage(&String::from_utf8_lossy(&output))
}

fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

async fn write_or_cancel<W>(
    writer: &mut W,
    bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<(), ExecutorError>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    tokio::select! {
        _ = cancel.cancelled() => Err(ExecutorError::Other("Cursor usage probe cancelled".to_owned())),
        result = writer.write_all(bytes) => result.map_err(ExecutorError::from),
    }
}

async fn sleep_or_cancel(
    duration: Duration,
    cancel: &CancellationToken,
) -> Result<(), ExecutorError> {
    tokio::select! {
        _ = cancel.cancelled() => Err(ExecutorError::Other("Cursor usage probe cancelled".to_owned())),
        _ = sleep(duration) => Ok(()),
    }
}

async fn read_until<R, F>(
    reader: &mut R,
    output: &mut Vec<u8>,
    duration: Duration,
    predicate: F,
    cancel: &CancellationToken,
) -> std::result::Result<(), &'static str>
where
    R: AsyncRead + Unpin,
    F: Fn(&str) -> bool,
{
    let deadline = Instant::now() + duration;
    let mut chunk = [0_u8; 4096];
    loop {
        if cancel.is_cancelled() {
            return Err("cancelled");
        }
        if predicate(&strip_ansi(&String::from_utf8_lossy(output))) {
            return Ok(());
        }
        let read = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled"),
            result = timeout(
                deadline.saturating_duration_since(Instant::now()),
                reader.read(&mut chunk),
            ) => result
                .map_err(|_| "timed out")?
                .map_err(|_| "terminal output could not be read")?,
        };
        if read == 0 {
            return Err("process exited early");
        }
        output.extend_from_slice(&chunk[..read]);
    }
}

fn parse_cursor_usage(output: &str) -> Result<Value, ExecutorError> {
    parse_cursor_usage_panel(output).or_else(|_| parse_cursor_usage_pools(output))
}

fn parse_cursor_usage_panel(output: &str) -> Result<Value, ExecutorError> {
    let text = strip_ansi(output);
    let lines = text.lines().map(str::trim).collect::<Vec<_>>();
    let usage_start = lines
        .iter()
        .rposition(|line| line.contains("Monthly plan and on-demand usage"))
        .map(|index| index.saturating_sub(1))
        .ok_or_else(|| {
            ExecutorError::Other("Cursor /usage returned no usage summary".to_owned())
        })?;
    let pools = lines[usage_start..]
        .iter()
        .copied()
        .take_while(|line| !line.contains("View in dashboard"))
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("usage")
                || lower.contains("included")
                || lower.contains("auto")
                || lower.contains("api")
                || lower.contains("on-demand")
                || lower.contains("reset")
        })
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if pools.is_empty() {
        return Err(ExecutorError::Other(
            "Cursor /usage returned no recognizable quota pools".to_owned(),
        ));
    }
    let header = pools.iter().find(|line| line.starts_with("Usage"));
    let plan = header
        .and_then(|line| line.split('•').nth(1))
        .and_then(|tail| {
            tail.split_once("Resets")
                .map(|(plan, _)| plan.trim().to_owned())
        });
    let resets_at = header.and_then(|line| {
        line.split_once("Resets")
            .map(|(_, reset)| reset.trim().to_owned())
    });
    let percentage = |category: &str| {
        pools
            .iter()
            .find(|line| line.starts_with(category))
            .and_then(|line| line.split_whitespace().find(|part| part.ends_with('%')))
            .and_then(|part| part.trim_end_matches('%').parse::<u8>().ok())
    };
    let on_demand_enabled = pools
        .iter()
        .find(|line| line.starts_with("On-Demand"))
        .map(|line| !line.to_ascii_lowercase().contains("disabled"));
    Ok(serde_json::json!({
        "plan": plan,
        "resets_at": resets_at,
        "categories": {
            "included": percentage("Included"),
            "auto": percentage("Auto"),
            "api": percentage("API"),
        },
        "on_demand_enabled": on_demand_enabled,
        "pools": pools,
        "raw_kind": "cursor_interactive_usage"
    }))
}

fn parse_cursor_usage_pools(output: &str) -> Result<Value, ExecutorError> {
    let text = strip_ansi(output);
    let pools = text
        .lines()
        .map(str::trim)
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("plan")
                || lower.contains("included")
                || lower.contains("auto")
                || lower.contains("api")
                || lower.contains("on-demand")
                || lower.contains("reset")
        })
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if pools.is_empty() {
        return Err(ExecutorError::Other(
            "Cursor /usage returned no quota pools".to_owned(),
        ));
    }
    Ok(serde_json::json!({ "pools": pools, "raw_kind": "cursor_interactive_usage" }))
}

fn strip_ansi(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for code in chars.by_ref() {
                if ('@'..='~').contains(&code) {
                    break;
                }
            }
        } else if ch != '\r' {
            output.push(ch);
        }
    }
    output
}

async fn stream_child_output(
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    writer: &mut LogWriter,
    cancel: CancellationToken,
) -> Result<CursorStreamResult, ExecutorError> {
    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut stderr_lines = BufReader::new(stderr).lines();
    let mut stdout_done = false;
    let mut stderr_done = false;
    let mut cancelled = false;
    let mut agent_session_id = None;
    let mut summary = None;
    let mut assistant_text = String::new();
    let mut error = None;
    let mut stderr_tail = String::new();
    let mut usage = None;

    while !stdout_done || !stderr_done {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                cancelled = true;
                break;
            }
            line = stdout_lines.next_line(), if !stdout_done => {
                match line? {
                    Some(line) => {
                        if let Ok(event) = serde_json::from_str::<Value>(&line) {
                            capture_cursor_event(
                                &event,
                                &mut agent_session_id,
                                &mut summary,
                                &mut assistant_text,
                                &mut error,
                                &mut usage,
                            );
                            writer
                                .write(classify_cursor_event(&event), LogStream::Main, event)
                                .await?;
                        } else {
                            writer
                                .write(
                                    LogKind::Stdout,
                                    LogStream::Main,
                                    serde_json::json!({ "line": line }),
                                )
                                .await?;
                        }
                    }
                    None => stdout_done = true,
                }
            }
            line = stderr_lines.next_line(), if !stderr_done => {
                match line? {
                    Some(line) => {
                        push_tail(&mut stderr_tail, &line, 2000);
                        writer
                            .write(
                                LogKind::Stderr,
                                LogStream::Main,
                                serde_json::json!({ "line": line }),
                            )
                            .await?;
                    }
                    None => stderr_done = true,
                }
            }
        }
    }

    Ok(CursorStreamResult {
        cancelled,
        agent_session_id,
        summary,
        error,
        stderr_tail,
        usage,
    })
}

fn capture_cursor_event(
    event: &Value,
    agent_session_id: &mut Option<String>,
    summary: &mut Option<String>,
    assistant_text: &mut String,
    error: &mut Option<String>,
    usage: &mut Option<executors::TokenUsage>,
) {
    if agent_session_id.is_none() {
        *agent_session_id = extract_session_id(event);
    }

    match event_type(event) {
        "assistant" => {
            if let Some(text) = extract_message_text(event) {
                assistant_text.push_str(&text);
                *summary = Some(truncate_summary(assistant_text));
            }
        }
        "result" => {
            if let Some(value) = event.get("usage") {
                *usage = Some(executors::TokenUsage {
                    input_tokens: cursor_i64(value, &["inputTokens", "input_tokens"]),
                    output_tokens: cursor_i64(value, &["outputTokens", "output_tokens"]),
                    cache_read_tokens: cursor_i64(value, &["cacheReadTokens", "cache_read_tokens"]),
                    cache_write_tokens: cursor_i64(
                        value,
                        &["cacheWriteTokens", "cache_write_tokens"],
                    ),
                    cost_usd: None,
                    model: event
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
            }
            if let Some(text) = event.get("result").and_then(Value::as_str) {
                *summary = Some(truncate_summary(text));
            }
            if event
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                *error = Some(
                    event
                        .get("result")
                        .and_then(Value::as_str)
                        .filter(|text| !text.trim().is_empty())
                        .unwrap_or("cursor-agent result marked error")
                        .to_owned(),
                );
            }
        }
        _ => {}
    }
}

fn cursor_i64(value: &Value, keys: &[&str]) -> i64 {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_i64))
        .unwrap_or_default()
}

fn classify_cursor_event(event: &Value) -> LogKind {
    match event_type(event) {
        "assistant" => LogKind::AssistantDelta,
        "tool_call" => {
            if event.get("subtype").and_then(Value::as_str) == Some("completed") {
                LogKind::ToolResult
            } else {
                LogKind::ToolCall
            }
        }
        "user" => LogKind::User,
        "system" | "result" => LogKind::SessionInfo,
        _ => LogKind::Stdout,
    }
}

fn should_force(config: &CursorConfig) -> bool {
    config.force.unwrap_or({
        !matches!(
            config.permission_policy.as_ref(),
            Some(PermissionPolicy::Plan)
        )
    })
}

fn validate_project_copilot_config(
    config: &CursorConfig,
) -> Result<&ProjectCopilotMcp, ExecutorError> {
    if config.command_overrides.base_command_override.is_some()
        || config
            .command_overrides
            .additional_params
            .as_ref()
            .is_some_and(|args| !args.is_empty())
    {
        return Err(ExecutorError::Other(
            "Project Copilot Agent config does not satisfy MCP-only harness policy".to_owned(),
        ));
    }
    validate_cursor_project_copilot_environment(&config.command_overrides.env)?;
    let mcp = config.forge_project_copilot.as_ref().ok_or_else(|| {
        ExecutorError::Other("Project Copilot MCP descriptor is missing".to_owned())
    })?;
    let token = config
        .command_overrides
        .env
        .as_ref()
        .and_then(|env| env.get(PROJECT_COPILOT_TOKEN_ENV))
        .ok_or_else(|| ExecutorError::Other("Project Copilot MCP token is missing".to_owned()))?;
    if mcp.mcp_url.contains(token) {
        return Err(ExecutorError::Other(
            "Project Copilot MCP token must not appear in its URL".to_owned(),
        ));
    }
    validate_project_copilot_descriptor(mcp)?;
    Ok(mcp)
}

fn validate_cursor_project_copilot_environment(
    env: &Option<HashMap<String, String>>,
) -> Result<(), ExecutorError> {
    const RUNTIME_ENV_ALLOWLIST: &[&str] = &[
        PROJECT_COPILOT_TOKEN_ENV,
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "XAI_API_KEY",
        "OPENROUTER_API_KEY",
        "CURSOR_API_KEY",
    ];
    let Some(env) = env else {
        return Err(ExecutorError::Other(
            "Project Copilot MCP token is missing".to_owned(),
        ));
    };
    if !env
        .get(PROJECT_COPILOT_TOKEN_ENV)
        .is_some_and(|token| !token.is_empty())
        || env
            .keys()
            .any(|key| !RUNTIME_ENV_ALLOWLIST.contains(&key.as_str()))
    {
        return Err(ExecutorError::Other(
            "Project Copilot runtime environment contains unsupported values".to_owned(),
        ));
    }
    Ok(())
}

fn validate_project_copilot_descriptor(mcp: &ProjectCopilotMcp) -> Result<(), ExecutorError> {
    if !valid_project_copilot_mcp_url(&mcp.mcp_url)
        || mcp.enabled_tools.iter().any(|tool| {
            tool.is_empty()
                || !tool
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        })
    {
        return Err(ExecutorError::Other(
            "Project Copilot MCP descriptor is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn valid_project_copilot_mcp_url(url: &str) -> bool {
    let Some((scheme, remainder)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme, "http" | "https")
        || remainder.is_empty()
        || remainder.contains('?')
        || remainder.contains('#')
        || remainder.chars().any(char::is_whitespace)
    {
        return false;
    }
    let authority = remainder.split('/').next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@')
}

fn create_cursor_project_copilot_runtime(
    mcp: &ProjectCopilotMcp,
) -> Result<CursorProjectCopilotRuntime, ExecutorError> {
    validate_project_copilot_descriptor(mcp)?;
    let external_servers = cursor_global_mcp_server_names()?;
    let root = TempfileBuilder::new()
        .prefix("forge-cursor-copilot-")
        .tempdir()
        .map_err(|error| {
            ExecutorError::Other(format!(
                "failed to create Cursor Project Copilot runtime directory: {error}"
            ))
        })?;
    let project_cursor_dir = root.path().join(".cursor");
    let global_config_dir = root.path().join("cursor-config");
    fs::create_dir(&project_cursor_dir)
        .and_then(|_| fs::create_dir(&global_config_dir))
        .map_err(|error| {
            ExecutorError::Other(format!(
                "failed to create Cursor Project Copilot configuration directories: {error}"
            ))
        })?;

    let policy = cursor_project_copilot_permissions(mcp, &external_servers);
    let global_config = serde_json::json!({
        "version": 1,
        "editor": {"vimMode": false},
        "approvalMode": "allowlist",
        "permissions": policy.clone()
    });
    let project_config = serde_json::json!({
        "version": 1,
        "editor": {"vimMode": false},
        "permissions": policy
    });
    let mcp_config = serde_json::json!({
        "mcpServers": {
            (CURSOR_COPILOT_MCP_SERVER): {
                "url": &mcp.mcp_url,
                "headers": {
                    "Authorization": format!("Bearer ${{env:{PROJECT_COPILOT_TOKEN_ENV}}}")
                }
            }
        }
    });
    write_private_cursor_config(&global_config_dir.join("cli-config.json"), &global_config)?;
    write_private_cursor_config(&project_cursor_dir.join("cli.json"), &project_config)?;
    write_private_cursor_config(&project_cursor_dir.join("mcp.json"), &mcp_config)?;
    Ok(CursorProjectCopilotRuntime {
        root,
        global_config_dir,
    })
}

fn cursor_project_copilot_permissions(
    mcp: &ProjectCopilotMcp,
    other_servers: &[String],
) -> serde_json::Value {
    let mut allow = mcp
        .enabled_tools
        .iter()
        .map(|tool| format!("Mcp({CURSOR_COPILOT_MCP_SERVER}:{tool})"))
        .collect::<Vec<_>>();
    allow.sort();
    allow.dedup();

    let mut deny = vec![
        "Read(*)".to_owned(),
        "Write(*)".to_owned(),
        "Shell(*)".to_owned(),
        "WebFetch(*)".to_owned(),
    ];
    deny.extend(
        other_servers
            .iter()
            .filter(|server| server.as_str() != CURSOR_COPILOT_MCP_SERVER)
            .map(|server| format!("Mcp({server}:*)")),
    );
    deny.sort();
    deny.dedup();
    serde_json::json!({"allow": allow, "deny": deny})
}

fn cursor_global_mcp_server_names() -> Result<Vec<String>, ExecutorError> {
    let Some(path) = dirs::home_dir().map(|home| home.join(".cursor/mcp.json")) else {
        return Ok(Vec::new());
    };
    let contents = match fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(ExecutorError::Other(format!(
                "failed to read Cursor MCP server names for Project Copilot: {error}"
            )));
        }
    };
    let document: Value = serde_json::from_str(&contents).map_err(|_| {
        ExecutorError::Other(
            "Cursor global MCP config is invalid; refusing Project Copilot without a complete server denylist"
                .to_owned(),
        )
    })?;
    let Some(servers) = document.get("mcpServers") else {
        return Ok(Vec::new());
    };
    let servers = servers.as_object().ok_or_else(|| {
        ExecutorError::Other(
            "Cursor global MCP server list is invalid; refusing Project Copilot".to_owned(),
        )
    })?;
    let mut names = Vec::with_capacity(servers.len());
    for name in servers.keys() {
        if name != CURSOR_COPILOT_MCP_SERVER && !valid_cursor_mcp_server_name(name) {
            return Err(ExecutorError::Other(
                "Cursor global MCP server name cannot be safely denied; refusing Project Copilot"
                    .to_owned(),
            ));
        }
        names.push(name.clone());
    }
    Ok(names)
}

fn valid_cursor_mcp_server_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn write_private_cursor_config(path: &Path, value: &Value) -> Result<(), ExecutorError> {
    let bytes = serde_json::to_vec(value).map_err(|error| {
        ExecutorError::Other(format!(
            "failed to encode Cursor Project Copilot config: {error}"
        ))
    })?;
    fs::write(path, bytes).map_err(|error| {
        ExecutorError::Other(format!(
            "failed to write Cursor Project Copilot config: {error}"
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|error| {
            ExecutorError::Other(format!(
                "failed to protect Cursor Project Copilot config: {error}"
            ))
        })?;
    }
    Ok(())
}

async fn ensure_cursor_project_copilot_cli_supported() -> Result<(), ExecutorError> {
    let output = crate::command::output_with_timeout(
        {
            let mut command = tokio::process::Command::new("cursor-agent");
            command.arg("--help");
            command
        },
        Duration::from_secs(5),
    )
    .await
    .filter(|output| output.status.success())
    .ok_or_else(|| {
        ExecutorError::Unavailable(
            "Project Copilot could not verify Cursor Agent's print and stream-json options"
                .to_owned(),
        )
    })?;
    let help = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if cursor_project_copilot_cli_supports_policy(&help) {
        Ok(())
    } else {
        Err(ExecutorError::Unavailable(
            "Project Copilot requires Cursor Agent CLI support for -p and --output-format"
                .to_owned(),
        ))
    }
}

fn cursor_project_copilot_cli_supports_policy(help: &str) -> bool {
    let normalized = help.split_whitespace().collect::<Vec<_>>().join(" ");
    normalized.contains("-p") && normalized.contains("--output-format")
}

fn cursor_run_error(status: ExitStatus, stderr_tail: &str) -> String {
    let mut message = format!("cursor-agent exited with status {status}");
    let trimmed = stderr_tail.trim();
    if !trimmed.is_empty() {
        message.push_str("\nstderr:\n");
        message.push_str(trimmed);
    }
    message
}

fn event_type(event: &Value) -> &str {
    event.get("type").and_then(Value::as_str).unwrap_or("")
}

fn extract_session_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            for key in ["session_id", "sessionId", "sessionID"] {
                if let Some(id) = map.get(key).and_then(Value::as_str)
                    && !id.trim().is_empty()
                {
                    return Some(id.to_owned());
                }
            }
            for key in ["message", "data", "result"] {
                if let Some(id) = map.get(key).and_then(extract_session_id) {
                    return Some(id);
                }
            }
            None
        }
        Value::Array(values) => values.iter().find_map(extract_session_id),
        _ => None,
    }
}

fn extract_message_text(value: &Value) -> Option<String> {
    let content = value
        .get("message")
        .and_then(|message| message.get("content"))?;
    match content {
        Value::Array(parts) => {
            let text = parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("");
            if text.trim().is_empty() {
                None
            } else {
                Some(text)
            }
        }
        Value::String(text) if !text.trim().is_empty() => Some(text.to_owned()),
        _ => None,
    }
}

fn push_tail(buffer: &mut String, line: &str, max_chars: usize) {
    if !buffer.is_empty() {
        buffer.push('\n');
    }
    buffer.push_str(line);
    let len = buffer.chars().count();
    if len > max_chars {
        *buffer = buffer.chars().skip(len - max_chars).collect();
    }
}

fn truncate_summary(content: &str) -> String {
    if content.chars().count() <= MAX_SUMMARY_CHARS {
        content.to_owned()
    } else {
        content.chars().take(MAX_SUMMARY_CHARS).collect()
    }
}

fn parse_cursor_list_models(output: &str) -> Vec<String> {
    let mut models = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() || line.eq_ignore_ascii_case("available models") {
            continue;
        }
        let Some((id, _)) = line.split_once(" - ") else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() || id.contains(' ') {
            continue;
        }
        if !models.iter().any(|existing| existing == id) {
            models.push(id.to_owned());
        }
    }
    models
}

async fn discover_cursor_models() -> Result<Vec<String>, ExecutorError> {
    if !executable_in_path("cursor-agent") {
        return Err(ExecutorError::Unavailable(
            "Cursor CLI is not available on this daemon. Enter a model ID supported by the installed harness.".to_owned(),
        ));
    }

    let mut command = tokio::process::Command::new("cursor-agent");
    command.arg("--list-models");
    let output = crate::command::output_with_timeout(
        command,
        Duration::from_secs(LIST_MODELS_TIMEOUT_SECONDS),
    )
    .await
    .ok_or_else(|| {
        ExecutorError::Unavailable(
            "Cursor model discovery timed out or could not start. Enter a model ID supported by the installed harness.".to_owned(),
        )
    })?;
    if !output.status.success() {
        return Err(ExecutorError::Unavailable(
            "Cursor CLI could not list models for its current account. Enter a model ID supported by the harness.".to_owned(),
        ));
    }

    let models = parse_cursor_list_models(&String::from_utf8_lossy(&output.stdout));
    if models.is_empty() {
        return Err(ExecutorError::Unavailable(
            "Cursor CLI returned no model options. Enter a model ID supported by the harness."
                .to_owned(),
        ));
    }
    Ok(models)
}

fn detect_cursor_availability() -> AvailabilityInfo {
    if std::env::var("CURSOR_API_KEY")
        .ok()
        .is_some_and(|value| !value.trim().is_empty())
    {
        return AvailabilityInfo {
            status: AvailabilityStatus::Authenticated,
            authenticated_at: None,
            config_path: None,
        };
    }

    if !executable_in_path("cursor-agent") {
        return AvailabilityInfo {
            status: AvailabilityStatus::NotFound,
            authenticated_at: None,
            config_path: None,
        };
    }

    if cursor_status_authenticated() {
        return AvailabilityInfo {
            status: AvailabilityStatus::Authenticated,
            authenticated_at: None,
            config_path: None,
        };
    }

    AvailabilityInfo {
        status: AvailabilityStatus::Installed,
        authenticated_at: None,
        config_path: None,
    }
}

fn cursor_status_authenticated() -> bool {
    let mut command = std::process::Command::new("cursor-agent");
    command.arg("status");
    let Some(output) = command_output_timeout(command, Duration::from_secs(STATUS_TIMEOUT_SECONDS))
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }

    let mut combined = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
    combined.push_str(&String::from_utf8_lossy(&output.stderr).to_ascii_lowercase());
    if combined.contains("not authenticated")
        || combined.contains("authenticated: false")
        || combined.contains("authenticated false")
    {
        return false;
    }
    combined.contains("authenticated: true")
        || combined.contains("authenticated true")
        || combined.contains("logged in")
        || combined.contains("signed in")
}

fn command_output_timeout(mut command: std::process::Command, timeout: Duration) -> Option<Output> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(command.output());
    });
    rx.recv_timeout(timeout).ok()?.ok()
}

fn executable_in_path(name: &str) -> bool {
    which::which(name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use executors::CommandOverrides;

    #[test]
    fn generic_resume_uses_exact_session_and_start_clears_stale_session() {
        let stale = serde_json::json!({
            "resume_session_id":"old-session",
            "additional_params":["--resume=old-cli-session", "--continue", "--verbose"]
        });
        let start =
            crate::test_execution_context(executors::HarnessInvocation::Start, stale.clone());
        let start_config = CursorAdapter::resolve_config(&start);
        assert!(start_config.resume_session_id.is_none());
        assert_eq!(
            start_config.command_overrides.additional_params,
            Some(vec!["--verbose".to_owned()])
        );

        let resume = crate::test_execution_context(
            executors::HarnessInvocation::Resume {
                external_session_id: "exact-session".to_owned(),
            },
            stale,
        );
        let resume_config = CursorAdapter::resolve_config(&resume);
        assert_eq!(
            resume_config.resume_session_id.as_deref(),
            Some("exact-session")
        );
        assert_eq!(
            resume_config.command_overrides.additional_params,
            Some(vec!["--verbose".to_owned()])
        );
    }

    #[test]
    fn command_builder_maps_cursor_args() {
        let config = CursorConfig {
            model: Some("gpt-5".to_owned()),
            resume_session_id: Some("session-123".to_owned()),
            permission_policy: Some(PermissionPolicy::Supervised),
            command_overrides: CommandOverrides::default(),
            ..CursorConfig::default()
        };

        let cmd = CursorAdapter::build_command(&config, None);
        assert_eq!(cmd.as_std().get_program(), "cursor-agent");
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();

        assert_eq!(
            args,
            vec![
                "-p",
                "--output-format",
                "stream-json",
                "--force",
                "--model",
                "gpt-5",
                "--resume",
                "session-123",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn execution_detection_does_not_run_cursor_status_command() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("fixture directory creates");
        let executable = dir.path().join("cursor-agent");
        let marker = dir.path().join("invoked");
        std::fs::write(
            &executable,
            format!("#!/bin/sh\nprintf invoked > '{}'\n", marker.display()),
        )
        .expect("fake Cursor command writes");
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
            .expect("fake Cursor command is executable");

        let availability = CursorAdapter::new().detect(&serde_json::json!({
            "base_command_override": executable.display().to_string()
        }));

        assert!(matches!(
            availability.status,
            AvailabilityStatus::Authenticated | AvailabilityStatus::Installed
        ));
        assert_eq!(
            availability.config_path.as_deref(),
            Some(executable.to_str().unwrap())
        );
        assert!(
            !marker.exists(),
            "Cursor execution detection must inspect the executable without running it"
        );
    }

    #[test]
    fn small_prompt_stays_in_argv_without_runtime_storage() {
        let worktree = tempfile::tempdir().expect("temp worktree");
        let prompt = "small prompt";
        assert!(prompt.len() <= MAX_DIRECT_PROMPT_BYTES);
        let command = CursorAdapter::build_command(&CursorConfig::default(), None);
        assert!(!command.as_std().get_args().any(|arg| arg == "--add-dir"));
        assert!(!worktree.path().join(".forge").exists());
    }

    #[tokio::test]
    async fn cursor_usage_cache_isolated_by_effective_configuration() {
        let cache = Arc::new(AsyncMutex::new(HashMap::new()));
        let config_a = CursorConfig {
            command_overrides: CommandOverrides {
                base_command_override: Some("/opt/cursor-account-a".to_owned()),
                env: Some(HashMap::from([(
                    "CURSOR_PROFILE".to_owned(),
                    "account-a".to_owned(),
                )])),
                ..CommandOverrides::default()
            },
            ..CursorConfig::default()
        };
        let config_b = CursorConfig {
            command_overrides: CommandOverrides {
                base_command_override: Some("/opt/cursor-account-b".to_owned()),
                env: Some(HashMap::from([(
                    "CURSOR_PROFILE".to_owned(),
                    "account-b".to_owned(),
                )])),
                ..CommandOverrides::default()
            },
            ..CursorConfig::default()
        };

        let usage_a = cached_usage_lookup(
            &cache,
            CursorUsageContextKey::from_config(&config_a),
            || async { Ok(serde_json::json!({ "account": "a" })) },
        )
        .await;
        let usage_b = cached_usage_lookup(
            &cache,
            CursorUsageContextKey::from_config(&config_b),
            || async { Ok(serde_json::json!({ "account": "b" })) },
        )
        .await;

        assert_eq!(usage_a, Some(serde_json::json!({ "account": "a" })));
        assert_eq!(usage_b, Some(serde_json::json!({ "account": "b" })));
    }

    #[tokio::test]
    async fn cursor_usage_probe_failure_does_not_fall_back_to_another_configuration() {
        let cache = Arc::new(AsyncMutex::new(HashMap::new()));
        let config_a = CursorConfig {
            command_overrides: CommandOverrides {
                base_command_override: Some("/opt/cursor-account-a".to_owned()),
                ..CommandOverrides::default()
            },
            ..CursorConfig::default()
        };
        let config_b = CursorConfig {
            command_overrides: CommandOverrides {
                base_command_override: Some("/opt/cursor-account-b".to_owned()),
                ..CommandOverrides::default()
            },
            ..CursorConfig::default()
        };

        let _ = cached_usage_lookup(
            &cache,
            CursorUsageContextKey::from_config(&config_a),
            || async { Ok(serde_json::json!({ "account": "a" })) },
        )
        .await;
        let usage_b = cached_usage_lookup(
            &cache,
            CursorUsageContextKey::from_config(&config_b),
            || async { Err(ExecutorError::Other("probe failed".to_owned())) },
        )
        .await;

        assert_eq!(usage_b, None);
    }

    #[tokio::test]
    async fn cursor_usage_cache_reuses_only_the_same_configuration() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = Arc::new(AsyncMutex::new(HashMap::new()));
        let config = CursorConfig::default();
        let key = CursorUsageContextKey::from_config(&config);
        let probes = Arc::new(AtomicUsize::new(0));

        let first = cached_usage_lookup(&cache, key.clone(), {
            let probes = Arc::clone(&probes);
            move || async move {
                probes.fetch_add(1, Ordering::SeqCst);
                Ok(serde_json::json!({ "account": "a" }))
            }
        })
        .await;
        let second = cached_usage_lookup(&cache, key, {
            let probes = Arc::clone(&probes);
            move || async move {
                probes.fetch_add(1, Ordering::SeqCst);
                Ok(serde_json::json!({ "account": "unexpected" }))
            }
        })
        .await;

        assert_eq!(first, Some(serde_json::json!({ "account": "a" })));
        assert_eq!(second, first);
        assert_eq!(probes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn large_prompt_is_external_private_consumable_and_cleaned_without_worktree_changes() {
        let worktree = tempfile::tempdir().expect("temp worktree");
        let prompt = "x".repeat(400_000);
        let runtime = CursorAdapter::write_runtime_prompt(
            worktree.path().to_str().expect("worktree path"),
            "exec-1",
            &prompt,
        )
        .expect("write runtime prompt");
        let pointer = runtime.instruction();

        assert!(pointer.len() < 500);
        assert!(!runtime.path().starts_with(worktree.path()));
        assert!(!runtime.workspace_root().starts_with(worktree.path()));
        assert_eq!(
            std::fs::read_to_string(runtime.path()).expect("read prompt"),
            prompt
        );
        assert!(runtime.path().exists());
        let command =
            CursorAdapter::build_command(&CursorConfig::default(), Some(runtime.workspace_root()));
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let add_dir = args
            .iter()
            .position(|arg| arg == "--add-dir")
            .expect("large prompt grants Cursor access to its private directory");
        let expected_root = runtime.workspace_root().display().to_string();
        assert_eq!(
            args.get(add_dir + 1).map(String::as_str),
            Some(expected_root.as_str())
        );

        let mut fixture = std::process::Command::new("sh");
        fixture.args([
            "-c",
            "test -r \"$1\" && test \"$(wc -c < \"$1\")\" -eq \"$2\"",
            "cursor-prompt-fixture",
        ]);
        fixture.arg(runtime.path()).arg(prompt.len().to_string());
        assert!(fixture.status().expect("prompt fixture runs").success());

        drop(runtime);
        assert!(!worktree.path().join(".forge").exists());
    }

    #[cfg(unix)]
    #[test]
    fn large_prompt_runtime_storage_is_private_and_randomized() {
        use std::os::unix::fs::PermissionsExt;

        let worktree = tempfile::tempdir().expect("temp worktree");
        let first = CursorAdapter::write_runtime_prompt(
            worktree.path().to_str().expect("worktree path"),
            "same-execution",
            "first",
        )
        .expect("first runtime prompt");
        let second = CursorAdapter::write_runtime_prompt(
            worktree.path().to_str().expect("worktree path"),
            "same-execution",
            "second",
        )
        .expect("second runtime prompt");

        assert_eq!(
            first.root.path().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            first
                .file
                .as_file()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_ne!(first.root.path(), second.root.path());
        assert_ne!(first.path(), second.path());
    }

    #[tokio::test]
    async fn large_prompt_runtime_storage_is_removed_when_launch_fails() {
        let worktree = tempfile::tempdir().expect("temp worktree");
        let execution_id = format!(
            "launch-failure-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        );
        let prefix = format!("{CONTROL_DIR_PREFIX}{execution_id}-");
        let missing_program = worktree.path().join("missing-cursor-agent");
        let adapter = CursorAdapter::new();

        let result = adapter
            .execute(ExecutionContext {
                invocation: executors::HarnessInvocation::Start,
                task_id: "task-1".to_owned(),
                execution_id,
                role: "coder".to_owned(),
                task_role_capabilities: vec![],
                has_repository_workspace: false,
                review_read_paths: Vec::new(),
                worktree_path: worktree.path().display().to_string(),
                description: "x".repeat(MAX_DIRECT_PROMPT_BYTES + 1),
                agent_config: serde_json::json!({
                    "base_command_override": missing_program.display().to_string()
                }),
                logs_path: worktree
                    .path()
                    .join("execution.jsonl")
                    .display()
                    .to_string(),
                heartbeat_interval_seconds: 30,
                max_turns: None,
                availability_probe: false,
                log_sender: None,
            })
            .await;

        assert!(result.is_err());
        let leftovers = fs::read_dir(std::env::temp_dir())
            .expect("runtime directory readable")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().starts_with(&prefix));
        assert!(!leftovers, "launch failure left a Cursor control directory");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn large_prompt_adapter_fixture_can_read_external_runtime_file() {
        use std::os::unix::fs::PermissionsExt;

        let worktree = tempfile::tempdir().expect("temp worktree");
        let marker_dir = tempfile::tempdir().expect("marker directory");
        let marker = marker_dir.path().join("prompt.txt");
        let fake_cursor = worktree.path().join("fake-cursor-agent");
        std::fs::write(
            &fake_cursor,
            format!(
                "#!/bin/sh\nlast=\"\"\nfor arg in \"$@\"; do last=\"$arg\"; done\npath=$(printf '%s' \"$last\" | tr '\\`' '\\n' | sed -n '2p')\ntest -n \"$path\" && test -r \"$path\" || exit 23\ncat \"$path\" > \"{}\"\nprintf '%s\\n' '{{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}}'\n",
                marker.display()
            ),
        )
        .expect("fake Cursor writes");
        std::fs::set_permissions(&fake_cursor, std::fs::Permissions::from_mode(0o700))
            .expect("fake Cursor is executable");

        let execution_id = format!(
            "fixture-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        );
        let prefix = format!("{CONTROL_DIR_PREFIX}{execution_id}-");
        let prompt = "large prompt ".repeat(40_000);
        let result = CursorAdapter::new()
            .execute(ExecutionContext {
                invocation: executors::HarnessInvocation::Start,
                task_id: "task-1".to_owned(),
                execution_id,
                role: "coder".to_owned(),
                task_role_capabilities: vec![],
                has_repository_workspace: false,
                review_read_paths: Vec::new(),
                worktree_path: worktree.path().display().to_string(),
                description: prompt.clone(),
                agent_config: serde_json::json!({
                    "base_command_override": fake_cursor.display().to_string()
                }),
                logs_path: worktree
                    .path()
                    .join("execution.jsonl")
                    .display()
                    .to_string(),
                heartbeat_interval_seconds: 30,
                max_turns: None,
                availability_probe: false,
                log_sender: None,
            })
            .await
            .expect("Cursor fixture executes");

        assert_eq!(result.status, ExecutionOutcome::Completed);
        assert_eq!(
            std::fs::read_to_string(&marker).expect("fixture reads prompt"),
            prompt
        );
        assert!(!worktree.path().join(".forge").exists());
        let leftovers = fs::read_dir(std::env::temp_dir())
            .expect("runtime directory readable")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().starts_with(&prefix));
        assert!(!leftovers, "adapter left a Cursor control directory");
    }

    #[test]
    fn stale_runtime_directories_are_removed_but_recent_directories_survive() {
        let parent = tempfile::tempdir().expect("control parent");
        let stale = parent.path().join(format!("{CONTROL_DIR_PREFIX}stale"));
        let recent = parent.path().join(format!("{CONTROL_DIR_PREFIX}recent"));
        std::fs::create_dir(&stale).expect("stale dir");
        std::fs::create_dir(&recent).expect("recent dir");
        let now = SystemTime::now();
        let old = now - STALE_CONTROL_DIR_TTL - Duration::from_secs(1);
        std::fs::File::open(&stale)
            .expect("open stale dir")
            .set_modified(old)
            .expect("age stale dir");

        cleanup_stale_control_dirs_at(parent.path(), now).expect("cleanup runs");
        assert!(!stale.exists());
        assert!(recent.exists());
    }

    #[test]
    fn plan_policy_omits_force_unless_explicit() {
        let config = CursorConfig {
            permission_policy: Some(PermissionPolicy::Plan),
            command_overrides: CommandOverrides::default(),
            ..CursorConfig::default()
        };
        let cmd = CursorAdapter::build_command(&config, None);
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(!args.contains(&"--force".to_owned()));

        let config = CursorConfig {
            force: Some(true),
            permission_policy: Some(PermissionPolicy::Plan),
            command_overrides: CommandOverrides::default(),
            ..CursorConfig::default()
        };
        let cmd = CursorAdapter::build_command(&config, None);
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--force".to_owned()));
    }

    #[test]
    fn parses_cursor_list_models_text() {
        let models = parse_cursor_list_models(
            "Available models\n\nauto - Auto (default)\ncursor-grok-4.6-medium-fast - Cursor Grok 4.6 Medium Fast\n",
        );
        assert_eq!(models, vec!["auto", "cursor-grok-4.6-medium-fast"]);
    }

    #[test]
    fn captures_cursor_stream_fields() {
        let mut session_id = None;
        let mut summary = None;
        let mut assistant_text = String::new();
        let mut error = None;
        let mut usage = None;

        capture_cursor_event(
            &serde_json::json!({
                "type": "system",
                "session_id": "session-1"
            }),
            &mut session_id,
            &mut summary,
            &mut assistant_text,
            &mut error,
            &mut usage,
        );
        capture_cursor_event(
            &serde_json::json!({
                "type": "assistant",
                "message": {
                    "content": [
                        { "type": "text", "text": "hello" },
                        { "type": "text", "text": " world" }
                    ]
                },
                "session_id": "session-1"
            }),
            &mut session_id,
            &mut summary,
            &mut assistant_text,
            &mut error,
            &mut usage,
        );
        capture_cursor_event(
            &serde_json::json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "result": "final text",
                "session_id": "session-1",
                "usage": {
                    "inputTokens": 10,
                    "outputTokens": 4,
                    "cacheReadTokens": 3,
                    "cacheWriteTokens": 2
                }
            }),
            &mut session_id,
            &mut summary,
            &mut assistant_text,
            &mut error,
            &mut usage,
        );

        assert_eq!(session_id.as_deref(), Some("session-1"));
        assert_eq!(summary.as_deref(), Some("final text"));
        assert!(error.is_none());
        assert_eq!(usage.expect("usage").input_tokens, 10);
    }

    #[test]
    fn parses_cursor_interactive_quota_pools_without_inventing_numbers() {
        let usage = parse_cursor_usage(
            "\u{1b}[32mPlan: Pro\u{1b}[0m\r\nIncluded usage: 37%\r\nAuto requests reset Sep 1\r\n",
        )
        .expect("quota pools parse");

        assert_eq!(
            usage["pools"],
            serde_json::json!([
                "Plan: Pro",
                "Included usage: 37%",
                "Auto requests reset Sep 1"
            ])
        );
        assert_eq!(usage["raw_kind"], "cursor_interactive_usage");
    }
}
