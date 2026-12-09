use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::{
    ActorRef, AgentStatus, ExecutionRole, ExecutionStatus, ResumePolicy, StopReason,
    TaskLifecycleResponse, TaskRepositoryResponse, TaskRoleResponse, WorkspaceResponse,
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TaskAction {
    Start,
    Pause,
    Resume,
    Submit,
    RequestChanges,
    Approve,
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskActionsResponse {
    pub available_actions: Vec<TaskAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskResponse {
    pub id: String,
    pub project_id: String,
    pub repo_id: Option<String>,
    #[serde(default)]
    pub repositories: Vec<TaskRepositoryResponse>,
    #[serde(default)]
    #[ts(type = "number")]
    pub repository_set_revision: i64,
    #[serde(default)]
    pub repository_set_digest: Option<String>,
    #[serde(default)]
    pub repository_merge_batches: Vec<crate::TaskRepositoryMergeBatchResponse>,
    pub parent_task_id: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub lifecycle: TaskLifecycleResponse,
    #[ts(type = "number")]
    pub priority: i64,
    pub board_position: f64,
    #[ts(type = "number | null")]
    pub subtask_order: Option<i64>,
    #[serde(default)]
    pub task_roles: Vec<TaskRoleResponse>,
    pub execution_observability: TaskExecutionObservability,
    pub workspace: Option<WorkspaceResponse>,
    #[ts(type = "number | null")]
    pub external_issue_number: Option<i64>,
    pub external_issue_url: Option<String>,
    #[ts(type = "number")]
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskExecutionObservability {
    #[ts(type = "number")]
    pub execution_count: i64,
    pub total_runtime_seconds: f64,
    #[ts(type = "number")]
    pub total_input_tokens: i64,
    #[ts(type = "number")]
    pub total_output_tokens: i64,
    #[ts(type = "number")]
    pub total_cache_read_tokens: i64,
    #[ts(type = "number")]
    pub total_cache_write_tokens: i64,
    #[ts(type = "number")]
    pub total_tokens: i64,
    pub total_cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentResponse {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub profile_id: String,
    pub executor_type: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_policy: Option<String>,
    pub prompt_template: Option<String>,
    pub capabilities: Vec<String>,
    #[ts(type = "Record<string, unknown>")]
    pub config_json: Value,
    pub credential_handle_id: Option<String>,
    pub daemon_id: Option<String>,
    #[ts(type = "number")]
    pub max_concurrent_tasks: i64,
    pub status: AgentStatus,
    #[ts(type = "number | null")]
    pub active_execution_count: Option<i64>,
    pub effective_status: Option<String>,
    #[ts(type = "number")]
    pub total_runs: i64,
    #[ts(type = "number | null")]
    pub avg_duration_ms: Option<i64>,
    pub success_rate: Option<f64>,
    pub is_default: bool,
    pub paused: bool,
    pub owner_id: Option<String>,
    pub visibility: String,
    #[ts(type = "number")]
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DaemonResponse {
    pub id: String,
    pub machine_id: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub agent_version: Option<String>,
    pub status: String,
    pub last_report_at: Option<String>,
    #[ts(type = "Array<Record<string, unknown>>")]
    pub detected_clis: Value,
    #[ts(type = "Record<string, unknown>")]
    pub labels: Value,
    pub owner_id: Option<String>,
    pub visibility: String,
    #[ts(type = "number")]
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedCli {
    pub kind: String,
    pub availability: String,
    pub config_path: Option<String>,
    pub version: Option<String>,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonRegisterRequest {
    pub machine_id: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub agent_version: Option<String>,
    pub labels: Option<Value>,
    pub runtimes: Option<Vec<RuntimeReport>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonRegisterResponse {
    pub daemon_id: String,
    pub registration_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonReportRequest {
    pub detected_clis: Vec<DetectedCli>,
    pub runtimes: Option<Vec<RuntimeReport>>,
    pub labels: Option<Value>,
    pub active_execution_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeReport {
    pub kind: String,
    pub workspace_root: String,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliProjectionAgent {
    pub id: String,
    pub name: String,
    pub executor_type: String,
    pub effective_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliProjectionItem {
    pub daemon_id: String,
    pub daemon_hostname: String,
    pub daemon_status: String,
    pub kind: String,
    pub availability: String,
    pub config_path: Option<String>,
    pub version: Option<String>,
    pub path: Option<String>,
    pub agents: Vec<CliProjectionAgent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliProjectionResponse {
    pub items: Vec<CliProjectionItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExecutionUsageResponse {
    pub id: String,
    pub execution_id: String,
    pub provider: String,
    pub model: String,
    #[ts(type = "number")]
    pub input_tokens: i64,
    #[ts(type = "number")]
    pub output_tokens: i64,
    #[ts(type = "number")]
    pub cache_read_tokens: i64,
    #[ts(type = "number")]
    pub cache_write_tokens: i64,
    pub cost_usd: Option<f64>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskUsageSummaryResponse {
    #[ts(type = "number")]
    pub total_input_tokens: i64,
    #[ts(type = "number")]
    pub total_output_tokens: i64,
    #[ts(type = "number")]
    pub total_cache_read_tokens: i64,
    #[ts(type = "number")]
    pub total_cache_write_tokens: i64,
    pub total_cost_usd: Option<f64>,
    #[ts(type = "number")]
    pub execution_count: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ExecutionLogKind {
    Stdout,
    Stderr,
    ToolCall,
    ToolResult,
    Assistant,
    AssistantDelta,
    User,
    System,
    FileChange,
    ShellCommand,
    ApprovalQuestion,
    SessionInfo,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ExecutionLogStream {
    Main,
    Heartbeat,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExecutionLogEntry {
    #[ts(type = "number")]
    pub schema_version: u32,
    #[ts(type = "number")]
    pub sequence: u64,
    pub timestamp: String,
    pub execution_id: String,
    pub kind: ExecutionLogKind,
    pub stream: ExecutionLogStream,
    #[ts(type = "unknown")]
    pub payload: Value,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExecutionLogsResponse {
    pub items: Vec<ExecutionLogEntry>,
    pub has_more: bool,
    #[ts(type = "number | null")]
    pub next_sequence: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExecutionRepositoryResultResponse {
    pub repo_id: String,
    pub workspace_id: String,
    pub before_sha: Option<String>,
    pub after_sha: Option<String>,
    pub snapshot_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExecutionResponse {
    pub id: String,
    pub task_id: String,
    pub actor_ref: Option<ActorRef>,
    pub role: ExecutionRole,
    pub status: ExecutionStatus,
    pub parent_execution_id: Option<String>,
    pub harness_session_id: Option<String>,
    pub prompt: Option<String>,
    pub summary: Option<String>,
    pub logs_path: Option<String>,
    pub before_sha: Option<String>,
    pub after_sha: Option<String>,
    pub error: Option<String>,
    pub stop_reason: Option<StopReason>,
    pub stopped_by: Option<String>,
    pub resume_policy: Option<ResumePolicy>,
    pub stopped_at: Option<String>,
    #[ts(type = "Record<string, unknown> | null")]
    pub executor_config_snapshot: Option<Value>,
    pub workspace_id: Option<String>,
    pub work_unit_id: Option<String>,
    #[ts(type = "number | null")]
    pub work_unit_version: Option<i64>,
    #[serde(default)]
    pub repository_results: Vec<ExecutionRepositoryResultResponse>,
    pub usage: Option<Vec<ExecutionUsageResponse>>,
    #[serde(default)]
    #[ts(type = "Record<string, unknown> | null")]
    pub account_usage: Option<Value>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[ts(export)]
pub struct PromptPreviewResponse {
    pub system: String,
    pub user: String,
    pub tools: Option<Vec<String>>,
}

/// Server-derived eligibility for one explicit availability attempt on an exact
/// failed Agent WorkUnit Execution. This is not a quota or review approval.
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct ExecutionAvailabilityRetryResponse {
    pub execution_id: String,
    pub work_unit_id: Option<String>,
    #[ts(type = "number | null")]
    pub work_unit_version: Option<i64>,
    #[ts(type = "number")]
    pub task_version: i64,
    #[ts(type = "number")]
    pub lifecycle_version: i64,
    pub can_retry_now: bool,
    pub is_current_failure: bool,
    pub retry_at: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct RetryExecutionAvailabilityRequest {
    #[ts(type = "number")]
    pub expected_task_version: i64,
    #[ts(type = "number")]
    pub expected_lifecycle_version: i64,
    #[ts(type = "number")]
    pub expected_work_unit_version: i64,
    pub idempotency_key: String,
}

#[cfg(test)]
mod availability_retry_request_tests {
    #[test]
    fn retry_body_cannot_supply_a_probe_or_change_actor_configuration() {
        let mut body = serde_json::json!({"expected_task_version":1,"expected_lifecycle_version":1,
            "expected_work_unit_version":1,"idempotency_key":"retry"});
        assert!(
            serde_json::from_value::<super::RetryExecutionAvailabilityRequest>(body.clone())
                .is_ok()
        );
        body["availability_probe"] = serde_json::json!(true);
        assert!(
            serde_json::from_value::<super::RetryExecutionAvailabilityRequest>(body.clone())
                .is_err()
        );
        body.as_object_mut().unwrap().remove("availability_probe");
        body["agent_id"] = serde_json::json!("other-agent");
        assert!(serde_json::from_value::<super::RetryExecutionAvailabilityRequest>(body).is_err());
    }
}
