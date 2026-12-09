#![forbid(unsafe_code)]

pub mod adapter;
pub mod command;
pub mod config;
pub mod effective_policy;
pub mod git_identity;
pub mod log_reader;
pub mod log_schema;
mod log_storage;
pub mod log_writer;
pub mod process_group;
pub mod shell;

pub use adapter::{
    AdapterExecutor, AvailabilityInfo, AvailabilityStatus, DiscoverContext, DiscoveredOptions,
    ExecutionOverrides, ExecutorKind, FallbackExecutor, HarnessAdapter, HarnessAdapterRegistry,
    HarnessPolicyInterpretation, UsageObservation, DEFAULT_ACCOUNT_COOLDOWN,
};
pub use api_types::{
    CapabilitySupport, HarnessCapabilities, HarnessInvocation, TaskRoleCapability,
};
pub use command::{build_shell_command_plan, ShellCommandPlan};
pub use config::{
    account_key, account_key_for_context, candidate_key, merge_overrides, normalize_harness_config,
    validate_ordered_fallback_routing, validate_same_agent_candidate, ClaudeCodeConfig,
    CodexConfig, CommandOverrides, CursorConfig, ExecutorCandidate, ExecutorRouting, GeminiConfig,
    NullConfig, OpencodeConfig, PermissionPolicy, ProjectCopilotMcp, RouteAttempt,
    RouteAttemptOutcome, ShellConfig, SmithConfig, FALLBACKS_CONFIG_KEY,
    ROUTING_POLICY_ORDERED_FALLBACK_V1, ROUTING_SNAPSHOT_KEY,
};
pub use log_reader::{LogReadResult, LogReader};
pub use log_schema::{LogEntry, LogKind, LogStream};
pub use log_writer::LogWriter;
pub use process_group::ProcessGroupChild;
pub use shell::{is_pid_alive, ShellExecutor};

use async_trait::async_trait;
use std::path::{Path, PathBuf};

/// Return writable repository children for a Forge workspace group root.
/// `None` identifies the legacy one-repository Workspace path. An empty list
/// identifies a group with no writable repositories, such as a review group.
pub fn workspace_group_writable_paths(worktree_path: &Path) -> Option<Vec<PathBuf>> {
    if worktree_path
        .parent()
        .and_then(Path::file_name)
        .is_none_or(|name| name != "groups")
    {
        return None;
    }
    let mut paths = Vec::new();
    let Ok(entries) = std::fs::read_dir(worktree_path) else {
        return Some(paths);
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return Some(Vec::new());
        };
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_dir())
            || !path.join(".git").exists()
            || std::fs::metadata(&path)
                .map(|metadata| metadata.permissions().readonly())
                .unwrap_or(true)
        {
            continue;
        }
        paths.push(path);
    }
    paths.sort();
    Some(paths)
}

/// Context passed to an executor when running a task.
#[derive(Debug, Clone)]
pub struct ExecutionContext {
    pub task_id: String,
    pub execution_id: String,
    /// Adapter routing label. `project_copilot` is a management run label and
    /// does not represent a persisted TaskRole or Task Execution.
    pub role: String,
    pub task_role_capabilities: Vec<api_types::TaskRoleCapability>,
    /// Whether this exact Execution has a repository Workspace. CLI adapters
    /// must not run Git operations for isolated non-repository contexts.
    pub has_repository_workspace: bool,
    /// Exact result Workspace roots authorized by Forge for read-only review.
    pub review_read_paths: Vec<String>,
    pub worktree_path: String,
    pub description: String,
    pub agent_config: serde_json::Value,
    pub invocation: api_types::HarnessInvocation,
    /// Trusted one-shot availability probe for this exact Execution. Only the
    /// server may set it from a durable Human request; adapters must treat it
    /// as transport metadata, never as Agent configuration.
    pub availability_probe: bool,
    pub logs_path: String,
    pub heartbeat_interval_seconds: u64,
    pub max_turns: Option<u32>,
    pub log_sender: Option<tokio::sync::mpsc::UnboundedSender<LogEntry>>,
}

/// Accumulated token usage from an executor run.
#[derive(Debug, Clone, Default)]
pub struct TokenUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub cost_usd: Option<f64>,
    pub model: Option<String>,
}

impl TokenUsage {
    /// Fold another candidate's usage into this one (fallback chains aggregate
    /// usage across every candidate that consumed billable tokens).
    pub fn absorb(&mut self, other: &TokenUsage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.cost_usd = match (self.cost_usd, other.cost_usd) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        if self.model.is_none() {
            self.model = other.model.clone();
        }
    }
}

/// Structured disposition of a failed execution. `TaskFailed` keeps the
/// existing budgeted retry semantics; `ExecutorUnavailable` means no
/// executor candidate could run (quota, missing CLI, or auth) and must not
/// consume task retry budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionFailureClass {
    TaskFailed,
    ExecutorUnavailable,
}

/// The candidate that actually ran an execution, as resolved by the
/// fallback layer. Persisted by the service layer for sticky selection.
#[derive(Debug, Clone)]
pub struct ResolvedExecutorCandidate {
    pub candidate_key: String,
    pub executor_type: ExecutorKind,
    pub config: serde_json::Value,
    pub harness_capabilities: api_types::HarnessCapabilities,
    pub effective_policy: api_types::EffectiveExecutionPolicy,
}

/// Result from an executor run.
#[derive(Debug, Clone, Default)]
pub struct ExecutionResult {
    pub status: ExecutionOutcome,
    pub after_sha: Option<String>,
    pub agent_session_id: Option<String>,
    /// Complete assistant response when an interactive executor exposes one.
    /// Full assistant output is retained for Task plan and review artifact creation.
    pub assistant_output: Option<String>,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub usage: Option<TokenUsage>,
    /// Latest provider/account quota snapshot emitted without a model turn.
    /// This is account-scoped telemetry, not Task usage or authority.
    pub account_usage: Option<serde_json::Value>,
    pub failure_class: Option<ExecutionFailureClass>,
    pub retry_after: Option<std::time::Duration>,
    pub resolved_candidate: Option<ResolvedExecutorCandidate>,
    /// Per-candidate attempt outcomes, in attempt order (route provenance).
    pub route_attempts: Vec<config::RouteAttempt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExecutionOutcome {
    Completed,
    /// Default so `..Default::default()` in constructors can never fabricate
    /// a success.
    #[default]
    Failed,
    Cancelled,
}

#[async_trait]
pub trait TaskExecutor: Send + Sync {
    /// Registered integrations which implement scoped Project management.
    /// An executor without this capability never advertises it implicitly.
    fn project_copilot_harnesses(&self) -> Vec<ExecutorKind> {
        Vec::new()
    }

    /// Reserve cancellation state before an admitted execution can be cancelled.
    /// Executors without shared process state may keep the default no-op.
    fn prepare_execution(&self, _execution_id: &str) {}

    /// Release cancellation state after the caller has persisted the terminal
    /// outcome. This lets callers keep cancellation effective through result
    /// persistence, even if the harness future has already returned.
    fn finish_execution(&self, _execution_id: &str) {}

    async fn execute(&self, ctx: ExecutionContext) -> Result<ExecutionResult, ExecutorError>;
    async fn cancel(&self, execution_id: &str) -> Result<(), ExecutorError>;

    async fn observe_usage(
        &self,
        _kind: ExecutorKind,
        _config: &serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> Result<Option<UsageObservation>, ExecutorError> {
        Ok(None)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExecutorError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// The candidate's quota or rate limit is exhausted. Candidate-level
    /// control flow for the fallback layer only — never the terminal channel.
    /// Carries any usage the candidate accumulated before hitting the cap so
    /// fallback chains keep accounting truthful.
    #[error("usage exhausted")]
    UsageExhausted {
        retry_after: Option<std::time::Duration>,
        usage: Option<TokenUsage>,
    },

    /// The candidate's CLI is missing or unauthenticated. Candidate-level
    /// control flow for the fallback layer only — never the terminal channel.
    #[error("executor unavailable: {0}")]
    Unavailable(String),

    #[error("executor error: {0}")]
    Other(String),

    #[error("unsupported harness capability {capability} ({support:?})")]
    UnsupportedCapability {
        capability: String,
        support: api_types::CapabilitySupport,
    },
}

impl ExecutorError {
    /// Availability failures are the only errors that may advance a
    /// fallback chain.
    pub fn is_availability(&self) -> bool {
        matches!(self, Self::UsageExhausted { .. } | Self::Unavailable(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn log_write_read_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("test.jsonl");

        let mut writer = LogWriter::new(&log_path, "exec-1".to_string(), 1024 * 1024);

        for i in 0..100 {
            writer
                .write(
                    LogKind::Stdout,
                    LogStream::Main,
                    serde_json::json!({"line": format!("line {i}")}),
                )
                .await
                .unwrap();
        }

        assert_eq!(writer.sequence(), 100);

        // Read from_sequence=50, limit=10
        let result = LogReader::read(&log_path, 50, 10).await.unwrap();
        assert_eq!(result.entries.len(), 10);
        assert_eq!(result.entries[0].sequence, 50);
        assert_eq!(result.entries[9].sequence, 59);
        assert!(result.has_more);
        assert_eq!(result.next_sequence, Some(60));

        // Tail last 5
        let tail_result = LogReader::tail(&log_path, 5).await.unwrap();
        assert_eq!(tail_result.entries.len(), 5);
        assert_eq!(tail_result.entries[0].sequence, 95);
        assert_eq!(tail_result.entries[4].sequence, 99);
        assert!(tail_result.has_more);
        assert_eq!(tail_result.next_sequence, Some(100));

        writer
            .write(
                LogKind::SessionInfo,
                LogStream::Main,
                serde_json::json!({"method": "thread/started"}),
            )
            .await
            .unwrap();
        writer
            .write(
                LogKind::User,
                LogStream::Main,
                serde_json::json!({"text": "follow-up"}),
            )
            .await
            .unwrap();
        for i in 0..10 {
            writer
                .write(
                    LogKind::Stdout,
                    LogStream::Main,
                    serde_json::json!({"line": format!("follow-up line {i}")}),
                )
                .await
                .unwrap();
        }

        let turn_tail_result = LogReader::tail(&log_path, 5).await.unwrap();
        assert_eq!(turn_tail_result.entries[0].sequence, 101);
        assert!(turn_tail_result.has_more);
    }

    #[tokio::test]
    async fn log_read_empty_delta_preserves_requested_next_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("empty-delta.jsonl");

        let mut writer = LogWriter::new(&log_path, "exec-1".to_string(), 1024 * 1024);
        writer
            .write(
                LogKind::Stdout,
                LogStream::Main,
                serde_json::json!({"line": "hello"}),
            )
            .await
            .unwrap();

        let result = LogReader::read(&log_path, 1, 10).await.unwrap();
        assert!(result.entries.is_empty());
        assert!(!result.has_more);
        assert_eq!(result.next_sequence, Some(1));
    }

    #[tokio::test]
    async fn log_rotation_preserves_every_entry() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("truncated.jsonl");

        // Very small segment size to exercise many rotations.
        let mut writer = LogWriter::new(&log_path, "exec-2".to_string(), 500);

        for i in 0..100 {
            writer
                .write(
                    LogKind::Stdout,
                    LogStream::Main,
                    serde_json::json!({"line": format!("line {i}")}),
                )
                .await
                .unwrap();
        }

        assert_eq!(writer.sequence(), 100);
        let result = LogReader::read(&log_path, 0, 101).await.unwrap();
        assert_eq!(result.entries.len(), 100);
        assert!(result.entries.iter().all(|entry| !entry.truncated));
        assert_eq!(result.entries.last().unwrap().sequence, 99);
    }

    #[tokio::test]
    async fn log_writer_appends_after_existing_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("append.jsonl");

        let mut first = LogWriter::new(&log_path, "exec-1".to_string(), 1024 * 1024);
        first
            .write(
                LogKind::User,
                LogStream::Main,
                serde_json::json!({"text": "first turn"}),
            )
            .await
            .unwrap();
        first
            .write(
                LogKind::Assistant,
                LogStream::Main,
                serde_json::json!({"text": "first response"}),
            )
            .await
            .unwrap();

        let mut second = LogWriter::new(&log_path, "exec-1".to_string(), 1024 * 1024);
        assert_eq!(second.sequence(), 2);
        second
            .write(
                LogKind::User,
                LogStream::Main,
                serde_json::json!({"text": "follow up"}),
            )
            .await
            .unwrap();

        let result = LogReader::read(&log_path, 0, 10).await.unwrap();
        let sequences = result
            .entries
            .iter()
            .map(|entry| entry.sequence)
            .collect::<Vec<_>>();
        assert_eq!(sequences, vec![0, 1, 2]);
    }
}
