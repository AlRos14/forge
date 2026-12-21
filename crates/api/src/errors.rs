use api_types::{
    ErrorResponse, TERMINAL_ACTIVE_EXECUTION, TERMINAL_ATTACH_TOKEN_INVALID,
    TERMINAL_DAEMON_UNAVAILABLE, TERMINAL_DISABLED, TERMINAL_INVALID_INPUT, TERMINAL_NOT_FOUND,
    TERMINAL_PATH_GUARDRAIL, TERMINAL_SESSION_LIMIT, TERMINAL_USER_LIMIT,
    TERMINAL_WORKSPACE_NOT_READY,
};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use db::DbError;
use serde_json::json;
use services::ServiceError;
use uuid::Uuid;

use crate::middleware;

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    details: Option<serde_json::Value>,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "bad_request",
            message: message.into(),
            details: None,
        }
    }

    pub fn bad_request_with_code(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn too_many_requests_with_code(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: message.into(),
            details: None,
        }
    }

    pub fn method_not_allowed(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::METHOD_NOT_ALLOWED,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn gone_with_code(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::GONE,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn not_found(entity: &'static str, id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: format!("{entity} not found: {id}"),
            details: Some(json!({ "entity": entity, "id": id })),
        }
    }

    pub fn not_found_with_code(
        code: &'static str,
        entity: &'static str,
        id: impl Into<String>,
    ) -> Self {
        let id = id.into();
        Self {
            status: StatusCode::NOT_FOUND,
            code,
            message: format!("{entity} not found: {id}"),
            details: Some(json!({ "entity": entity, "id": id })),
        }
    }

    pub fn execution_logs_unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "execution.logs_unavailable",
            message: message.into(),
            details: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal_error",
            message: message.into(),
            details: None,
        }
    }

    fn invalid_operation(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_operation",
            message: message.into(),
            details: None,
        }
    }

    pub fn invalid_operation_conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "invalid_operation",
            message: message.into(),
            details: None,
        }
    }

    pub fn conflict_with_code(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn conflict_with_code_and_details(
        code: &'static str,
        message: impl Into<String>,
        details: serde_json::Value,
    ) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code,
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn unauthorized_with_code(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn unprocessable(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn forbidden_with_code(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code,
            message: message.into(),
            details: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let request_id =
            middleware::current_request_id().unwrap_or_else(|| Uuid::new_v4().to_string());
        if self.status.is_server_error() {
            tracing::error!(
                status = %self.status,
                code = self.code,
                message = %self.message,
                details = ?self.details,
                request_id = %request_id,
                "api request failed"
            );
        }
        let body = ErrorResponse {
            code: self.code.to_owned(),
            message: self.message,
            details: self.details,
            request_id,
        };
        (self.status, Json(body)).into_response()
    }
}

impl From<ServiceError> for ApiError {
    fn from(error: ServiceError) -> Self {
        match error {
            ServiceError::DependencyGate => Self {
                status: StatusCode::CONFLICT,
                code: "dependency_gate",
                message: "task dependencies are not satisfied".to_owned(),
                details: None,
            },
            ServiceError::Db(error) => error.into(),
            ServiceError::Git(error) => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: "git_error",
                message: "git error".to_owned(),
                details: Some(json!({ "details": error.to_string() })),
            },
            ServiceError::NotFound { entity, id } => Self::not_found(entity, id),
            ServiceError::InvalidOperation { message } => Self::invalid_operation(message),
            ServiceError::DaemonStartRejected { message } => Self::invalid_operation(message),
            ServiceError::AuthorizationDenied { message } => {
                Self::forbidden_with_code("authorization.invalid", message)
            }
            ServiceError::RateLimited {
                retry_after_seconds,
            } => Self::too_many_requests_with_code(
                "provider_authorization.rate_limited",
                format!("retry provider authorization in {retry_after_seconds} seconds"),
            ),
            ServiceError::TaskActionUnavailable {
                available_actions,
                reason,
            } => Self::conflict_with_code_and_details(
                "task_action.unavailable",
                reason.clone(),
                json!({
                    "available_actions": available_actions,
                    "reason": reason,
                }),
            ),
            ServiceError::Conflict(message) => Self::conflict_with_code("conflict", message),
            ServiceError::Coordination { code, message } => {
                let status = if code.ends_with("not_authorized")
                    || code == "validation.catalog_forbidden"
                    || code == "human_decision.authority_required"
                    || code == "pr_feedback.policy_forbidden"
                    || code == "review.range.not_permitted"
                {
                    StatusCode::FORBIDDEN
                } else if code.ends_with("host_unavailable") {
                    StatusCode::SERVICE_UNAVAILABLE
                } else if code.ends_with("invalid_plan")
                    || code.ends_with("unsupported_plan_item")
                    || code.ends_with("human_turn_unsupported")
                    || matches!(
                        code,
                        "validation.check_unknown"
                            | "validation.subject_not_resolvable"
                            | "human_decision.invalid_options"
                            | "human_decision.evidence_invalid"
                            | "coordination.coordinator_harness_unsupported"
                            | "pr_feedback.extend_out_of_scope"
                            | "pr_feedback.plan_without_extend"
                            | "review.report.invalid_findings"
                            | "review.policy.invalid"
                            | "review.finding.not_waivable"
                            | "review.finding.rework_requires_human"
                            | "review.range.repo_not_writable"
                    )
                {
                    StatusCode::UNPROCESSABLE_ENTITY
                } else if code.ends_with("budget_exhausted")
                    || code == "review.checkpoint.limit_reached"
                {
                    StatusCode::TOO_MANY_REQUESTS
                } else {
                    // Every other domain rule violation, including review
                    // version, base and checkpoint conflicts, is a 409.
                    StatusCode::CONFLICT
                };
                Self {
                    status,
                    code,
                    message,
                    details: None,
                }
            }
            ServiceError::DaemonUnavailable { daemon_id } => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "daemon_unavailable",
                message: format!("daemon {daemon_id} is unavailable"),
                details: Some(json!({ "daemon_id": daemon_id })),
            },
            ServiceError::DaemonTimeout { daemon_id, method } => Self {
                status: StatusCode::GATEWAY_TIMEOUT,
                code: "daemon_timeout",
                message: format!("daemon {daemon_id} timed out handling {method}"),
                details: Some(json!({ "daemon_id": daemon_id, "method": method })),
            },
            ServiceError::Domain(message) => Self::bad_request_with_code("domain_error", message),
            ServiceError::MissingPrimaryRepo { project_id } => Self::conflict_with_code(
                "missing_primary_repo",
                format!("project {project_id} has no primary repo"),
            ),
            ServiceError::TaskRepositoriesInvalid => Self::bad_request_with_code(
                "task.repositories.invalid",
                "a non-empty Task repository set must have exactly one primary and no duplicate repository IDs",
            ),
            ServiceError::TaskRepositoryNotInProject => Self::unprocessable(
                "task.repositories.repo_not_in_project",
                "each Task repository must belong to the Task Project",
            ),
            ServiceError::TaskRepositoryReplanRequired => Self::conflict_with_code(
                "task.repositories.replan_required",
                "Task repository scope cannot change after an Execution or invalidate an explicit WorkUnit repository selection without an authorized replan",
            ),
            ServiceError::TaskRepositoryReplanRemovalBlocked { repo_id } => {
                Self::conflict_with_code_and_details(
                    "task.repositories.replan_removal_blocked",
                    format!("repository {repo_id} still has in-flight work"),
                    json!({ "repo_id": repo_id }),
                )
            }
            ServiceError::WorkUnitRepositoriesInvalid => Self::unprocessable(
                "work_unit.repositories.invalid",
                "WorkUnit repository IDs must be writable repositories of its Task",
            ),
            ServiceError::ProjectPrimaryRepoNotInProject => Self::unprocessable(
                "project.primary_repo_not_in_project",
                "the primary repository must belong to the Project",
            ),
            ServiceError::RepoMismatch { project_id } => Self::conflict_with_code(
                "repo_mismatch",
                format!("repo does not match primary repo for project {project_id}"),
            ),
            ServiceError::PrProviderMissing { repo_id } => Self::conflict_with_code(
                "pr_provider_missing",
                format!("PR provider missing for repo {repo_id}"),
            ),
            ServiceError::PrProviderTokenMissing { repo_id } => Self::conflict_with_code(
                "pr_provider_token_missing",
                format!("PR provider token missing for repo {repo_id}"),
            ),
            ServiceError::PrSyncFailure { task_id, details } => Self {
                status: StatusCode::BAD_GATEWAY,
                code: "pr_sync_failure",
                message: format!("PR sync failure for task {task_id}: {details}"),
                details: Some(json!({ "task_id": task_id, "details": details })),
            },
            ServiceError::AgentPaused { agent_id } => Self::conflict_with_code(
                "agent_paused",
                format!("agent {agent_id} is paused and cannot accept new work"),
            ),
            ServiceError::ExecutionStartUncertain { execution_id } => Self::conflict_with_code(
                "execution_start_uncertain",
                format!(
                    "provider Start for Execution {execution_id} may have taken effect and will not be retried automatically"
                ),
            ),
            ServiceError::ProjectPaused { project_id } => Self::conflict_with_code(
                "project_paused",
                format!("project {project_id} is paused"),
            ),
            ServiceError::GuardRejection { guard, reason } => {
                if reason.starts_with("SUBTASK_SEQUENCE_NOT_COMPLETE") {
                    Self {
                        status: StatusCode::PRECONDITION_FAILED,
                        code: "SUBTASK_SEQUENCE_NOT_COMPLETE",
                        message: "subtask sequence is not complete".to_owned(),
                        details: Some(json!({ "guard": guard, "reason": reason })),
                    }
                } else {
                    Self {
                        status: StatusCode::PRECONDITION_FAILED,
                        code: "guard_rejected",
                        message: format!("guard rejected: {guard}: {reason}"),
                        details: Some(json!({ "guard": guard, "reason": reason })),
                    }
                }
            }
            ServiceError::NestedSubtaskUnsupported => Self {
                status: StatusCode::BAD_REQUEST,
                code: "NESTED_SUBTASK_UNSUPPORTED",
                message: "nested subtasks are unsupported".to_string(),
                details: None,
            },
            ServiceError::SubtaskAssigneeUnsupported {
                root_coder_id,
                attempted,
            } => Self {
                status: StatusCode::CONFLICT,
                code: "SUBTASK_ASSIGNEE_UNSUPPORTED",
                message: "subtask assignee unsupported".to_string(),
                details: Some(json!({ "root_coder_id": root_coder_id, "attempted": attempted })),
            },
            ServiceError::SubtaskSequenceStarted { task_id } => Self {
                status: StatusCode::CONFLICT,
                code: "SUBTASK_SEQUENCE_STARTED",
                message: format!("subtask sequence already started for task {task_id}"),
                details: Some(json!({ "task_id": task_id })),
            },
            ServiceError::SubtaskManagedByRoot {
                task_id,
                root_task_id,
            } => Self {
                status: StatusCode::CONFLICT,
                code: "SUBTASK_MANAGED_BY_ROOT",
                message: format!("subtask {task_id} is managed by root {root_task_id}"),
                details: Some(json!({ "task_id": task_id, "root_task_id": root_task_id })),
            },
            ServiceError::ParentWorkspaceRequired { parent_task_id } => Self {
                status: StatusCode::CONFLICT,
                code: "PARENT_WORKSPACE_REQUIRED",
                message: format!("parent workspace required for task {parent_task_id}"),
                details: Some(json!({ "parent_task_id": parent_task_id })),
            },
            ServiceError::WorkspaceResetRequired { task_id, reason } => Self {
                status: StatusCode::CONFLICT,
                code: "WORKSPACE_RESET_REQUIRED",
                message: format!("workspace reset required for task {task_id}: {reason}"),
                details: Some(json!({ "task_id": task_id, "reason": reason })),
            },
            ServiceError::TaskSequenceAlreadyStarted { task_id } => Self {
                status: StatusCode::CONFLICT,
                code: "TASK_SEQUENCE_ALREADY_STARTED",
                message: format!("task sequence already started for task {task_id}"),
                details: Some(json!({ "task_id": task_id })),
            },
            ServiceError::TerminalDisabled => Self {
                status: StatusCode::FORBIDDEN,
                code: TERMINAL_DISABLED,
                message: "terminal access is disabled".to_owned(),
                details: None,
            },
            ServiceError::TerminalWorkspaceNotReady => Self {
                status: StatusCode::CONFLICT,
                code: TERMINAL_WORKSPACE_NOT_READY,
                message: "task workspace is not ready for terminal access".to_owned(),
                details: None,
            },
            ServiceError::TerminalSessionLimit { scope } => {
                let code = if scope == "user" {
                    TERMINAL_USER_LIMIT
                } else {
                    TERMINAL_SESSION_LIMIT
                };
                Self {
                    status: StatusCode::CONFLICT,
                    code,
                    message: format!("terminal session limit reached for {scope}"),
                    details: Some(json!({ "scope": scope })),
                }
            }
            ServiceError::TerminalDaemonUnavailable { daemon_id } => Self {
                status: StatusCode::CONFLICT,
                code: TERMINAL_DAEMON_UNAVAILABLE,
                message: format!("terminal daemon {daemon_id} is unavailable"),
                details: Some(json!({ "daemon_id": daemon_id })),
            },
            ServiceError::TerminalActiveExecution { workspace_id } => Self {
                status: StatusCode::CONFLICT,
                code: TERMINAL_ACTIVE_EXECUTION,
                message: format!("workspace {workspace_id} has active terminal or execution work"),
                details: Some(json!({ "workspace_id": workspace_id })),
            },
            ServiceError::TerminalAttachTokenInvalid => Self {
                status: StatusCode::FORBIDDEN,
                code: TERMINAL_ATTACH_TOKEN_INVALID,
                message: "terminal attach token is invalid".to_owned(),
                details: None,
            },
            ServiceError::TerminalPathGuardrail => Self {
                status: StatusCode::BAD_REQUEST,
                code: TERMINAL_PATH_GUARDRAIL,
                message: "terminal workspace path failed guardrail validation".to_owned(),
                details: None,
            },
            ServiceError::TerminalNotFound => Self {
                status: StatusCode::NOT_FOUND,
                code: TERMINAL_NOT_FOUND,
                message: "terminal session not found".to_owned(),
                details: None,
            },
            ServiceError::TerminalInvalidInput { message } => {
                Self::bad_request_with_code(TERMINAL_INVALID_INPUT, message)
            }
        }
    }
}

impl From<DbError> for ApiError {
    fn from(error: DbError) -> Self {
        match error {
            DbError::Sqlx(error)
                if error.as_database_error().is_some_and(|error| {
                    error.message() == "project copilot run authority is stale"
                }) =>
            {
                Self::forbidden_with_code(
                    "copilot_authority_lost",
                    "The Project Copilot delegation is no longer valid",
                )
            }
            DbError::Sqlx(error)
                if error
                    .as_database_error()
                    .is_some_and(|error| error.message() == "gate.review_coverage_missing") =>
            {
                Self::conflict_with_code(
                    "gate.review_coverage_missing",
                    "required review coverage is missing",
                )
            }
            DbError::NotFound => Self {
                status: StatusCode::NOT_FOUND,
                code: "not_found",
                message: "resource not found".to_owned(),
                details: None,
            },
            DbError::RepoInUse => Self {
                status: StatusCode::CONFLICT,
                code: "repo_in_use",
                message: "repository cannot be deleted while Tasks reference it".to_owned(),
                details: None,
            },
            DbError::ProjectAlreadyHasPrimaryRepo => Self::conflict_with_code(
                "project_already_has_primary_repo",
                "Project already has a primary repository",
            ),
            DbError::ProjectHasReleases => Self {
                status: StatusCode::CONFLICT,
                code: "project_has_releases",
                message: "Project cannot be deleted while immutable Releases are retained"
                    .to_owned(),
                details: None,
            },
            DbError::ProjectOwnerRequired { project_id } => Self::conflict_with_code(
                "last_project_owner",
                format!("account deletion would leave Project {project_id} without another owner"),
            ),
            DbError::LastAdmin => {
                Self::conflict_with_code("last_admin", "Cannot remove the last administrator")
            }
            DbError::ProjectAdminRequired => Self::forbidden_with_code(
                "project_admin_required",
                "Project owner or admin role is required",
            ),
            DbError::ProjectWriteRequired => Self::forbidden_with_code(
                "project_write_required",
                "Current Project write membership is required",
            ),
            DbError::ProjectCopilotActiveRun => Self::conflict_with_code(
                "copilot_run_active",
                "The Project Copilot already has an active turn",
            ),
            DbError::ProjectCopilotRunAuthority => Self::forbidden_with_code(
                "copilot_authority_lost",
                "The Project Copilot delegation is no longer valid",
            ),
            DbError::ProjectDependencyUnsatisfied => Self::conflict_with_code(
                "project_dependency_unsatisfied",
                "A prerequisite Task has not reached accepted, integrated completion",
            ),
            DbError::ProjectPlanBatchInactive => Self::conflict_with_code(
                "project_plan_batch_inactive",
                "The Project plan batch is not active",
            ),
            DbError::ProjectPlanApplyIncomplete => Self::conflict_with_code(
                "project_plan_apply_incomplete",
                "Project plan apply is incomplete; retry the same request with its idempotency key",
            ),
            DbError::ReviewCorrectionPrerequisitePending => Self::conflict_with_code(
                "review_correction_prerequisite_pending",
                "a same-repository range correction prerequisite or exact integrated base is still pending",
            ),
            DbError::ReviewCorrectionOwnerActive => Self::conflict_with_code(
                "review_correction_owner_active",
                "a pending range correction already owns this finding",
            ),
            DbError::VersionConflict => Self {
                status: StatusCode::CONFLICT,
                code: "version_conflict",
                message: "resource version conflict".to_owned(),
                details: None,
            },
            DbError::IdempotencyConflict => Self {
                status: StatusCode::CONFLICT,
                code: "idempotency_conflict",
                message: "idempotency key was already used for a different mutation".to_owned(),
                details: None,
            },
            DbError::TaskWorkspaceAuthorityBusy => Self::conflict_with_code(
                "coordination.turn_running",
                "a Task-scoped Execution or workspace lease still holds Task workspace authority; retry after the current coordination turn finishes",
            ),
            DbError::StaleOrchestratorAction => Self::conflict_with_code(
                "orchestrator_action.stale",
                "the orchestrator action authority is stale; the effect was not written",
            ),
            DbError::TaskVersionConflict { expected, actual } => Self {
                status: StatusCode::CONFLICT,
                code: "version_conflict",
                message: "task version changed before the move committed".to_owned(),
                details: Some(json!({
                    "expected_task_version": expected,
                    "actual_task_version": actual,
                })),
            },
            DbError::BoardRevisionConflict { expected, actual } => Self {
                status: StatusCode::CONFLICT,
                code: "board_revision_conflict",
                message: "board changed before the move committed".to_owned(),
                details: Some(json!({
                    "expected_board_revision": expected,
                    "actual_board_revision": actual,
                })),
            },
            DbError::InvalidTransition => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "invalid_transition",
                message: "invalid status transition".to_owned(),
                details: None,
            },
            DbError::CoordinationTurnBudgetExhausted => Self::conflict_with_code(
                "coordination.budget_exhausted",
                "Coordinator turn budget exhausted; a Human may authorize extra rounds",
            ),
            DbError::AgentAtCapacity => Self {
                status: StatusCode::CONFLICT,
                code: "agent_at_capacity",
                message: "agent is at capacity".to_owned(),
                details: None,
            },
            DbError::TaskAtCapacity => Self::conflict_with_code(
                "task_at_capacity",
                "Task has reached its automatic Execution capacity",
            ),
            DbError::TaskDispatchPaused => {
                Self::conflict_with_code("task_dispatch_paused", "Task dispatch is paused")
            }
            DbError::TaskDispatchCancelled => {
                Self::conflict_with_code("task_dispatch_cancelled", "Task dispatch is cancelled")
            }
            DbError::WorkUnitRecoveryPending => Self::conflict_with_code(
                "work_unit_recovery_pending",
                "WorkUnit must resolve its exact interrupted Execution before fresh admission",
            ),
            DbError::AgentPaused { agent_id } => Self::conflict_with_code(
                "agent_paused",
                format!("agent {agent_id} is paused and cannot accept new work"),
            ),
            DbError::WorkUnitNotOpen => Self::conflict_with_code(
                "work_unit_not_open",
                "WorkUnit must be open to admit an Execution",
            ),
            DbError::WorkUnitRoleMembershipInactive => Self::forbidden_with_code(
                "role_membership_inactive",
                "Execution Actor is not an active member of the WorkUnit role",
            ),
            DbError::WorkUnitWorkspaceUnavailable => Self::conflict_with_code(
                "work_unit_workspace_unavailable",
                "WorkUnit Workspace is not ready for Execution admission",
            ),
            DbError::WorkUnitReviewGroupUnavailable => Self::conflict_with_code(
                "work_unit_review_group_unavailable",
                "The exact read-only review WorkspaceGroup is not ready for Execution admission",
            ),
            DbError::WorkUnitExecutionAlreadyRunning => Self::conflict_with_code(
                "work_unit_execution_running",
                "WorkUnit already has a Running Execution",
            ),
            DbError::CycleDetected => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "cycle_detected",
                message: "dependency cycle detected".to_owned(),
                details: None,
            },
            DbError::InvalidCursor => Self {
                status: StatusCode::BAD_REQUEST,
                code: "invalid_cursor",
                message: "invalid pagination cursor".to_owned(),
                details: None,
            },
            DbError::PrActionNotAuthorized => Self::forbidden_with_code(
                "pr_action.not_authorized",
                "the exact PR admission, frozen policy or Decision does not authorize this action",
            ),
            DbError::PrReworkNotAuthorized => Self::forbidden_with_code(
                "pr_rework.not_authorized",
                "the exact feedback request and PR admission do not authorize this rework",
            ),
            DbError::Check(message) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "check_constraint",
                message,
                details: None,
            },
            DbError::InvalidSoftDelete => Self {
                status: StatusCode::BAD_REQUEST,
                code: "invalid_soft_delete",
                message: "resource cannot be deleted in its current state".to_owned(),
                details: None,
            },
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(error = %error, "API database operation failed");
        Self::internal("database operation failed")
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(error: serde_json::Error) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_json",
            message: error.to_string(),
            details: None,
        }
    }
}

impl From<std::io::Error> for ApiError {
    fn from(error: std::io::Error) -> Self {
        Self::internal(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::ApiError;
    use axum::http::StatusCode;
    use db::DbError;
    use services::ServiceError;

    #[test]
    fn multirepo_lifecycle_plan_unsupported_coordinator_harness_is_unprocessable() {
        let error = ApiError::from(ServiceError::Coordination {
            code: "coordination.coordinator_harness_unsupported",
            message: "unsupported coordinator".to_owned(),
        });
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.code, "coordination.coordinator_harness_unsupported");
    }

    #[test]
    fn task_workspace_authority_busy_and_stale_actions_are_typed_conflicts() {
        let busy = ApiError::from(DbError::TaskWorkspaceAuthorityBusy);
        assert_eq!(busy.status, StatusCode::CONFLICT);
        assert_eq!(busy.code, "coordination.turn_running");

        let busy_from_service =
            ApiError::from(ServiceError::from(DbError::TaskWorkspaceAuthorityBusy));
        assert_eq!(busy_from_service.status, StatusCode::CONFLICT);
        assert_eq!(busy_from_service.code, "coordination.turn_running");

        let stale = ApiError::from(DbError::StaleOrchestratorAction);
        assert_eq!(stale.status, StatusCode::CONFLICT);
        assert_eq!(stale.code, "orchestrator_action.stale");
    }

    #[test]
    fn project_plan_apply_incomplete_has_a_typed_conflict_code() {
        let error = ApiError::from(DbError::ProjectPlanApplyIncomplete);
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert_eq!(error.code, "project_plan_apply_incomplete");
    }

    #[test]
    fn work_unit_admission_failures_keep_stable_api_codes() {
        let cases = [
            (
                DbError::AgentAtCapacity,
                StatusCode::CONFLICT,
                "agent_at_capacity",
            ),
            (
                DbError::WorkUnitRoleMembershipInactive,
                StatusCode::FORBIDDEN,
                "role_membership_inactive",
            ),
            (
                DbError::WorkUnitNotOpen,
                StatusCode::CONFLICT,
                "work_unit_not_open",
            ),
            (
                DbError::WorkUnitWorkspaceUnavailable,
                StatusCode::CONFLICT,
                "work_unit_workspace_unavailable",
            ),
            (
                DbError::WorkUnitExecutionAlreadyRunning,
                StatusCode::CONFLICT,
                "work_unit_execution_running",
            ),
            (
                DbError::WorkUnitRecoveryPending,
                StatusCode::CONFLICT,
                "work_unit_recovery_pending",
            ),
        ];
        for (db_error, status, code) in cases {
            let error = ApiError::from(db_error);
            assert_eq!(error.status, status);
            assert_eq!(error.code, code);
        }

        let dependency = ApiError::from(ServiceError::from(DbError::DependencyGate));
        assert_eq!(dependency.status, StatusCode::CONFLICT);
        assert_eq!(dependency.code, "dependency_gate");

        for (db_error, code) in [
            (
                DbError::ProjectDependencyUnsatisfied,
                "project_dependency_unsatisfied",
            ),
            (
                DbError::ProjectPlanBatchInactive,
                "project_plan_batch_inactive",
            ),
            (
                DbError::ProjectPlanApplyIncomplete,
                "project_plan_apply_incomplete",
            ),
        ] {
            let error = ApiError::from(db_error);
            assert_eq!(error.status, StatusCode::CONFLICT);
            assert_eq!(error.code, code);
        }

        let uncertain = ApiError::from(ServiceError::ExecutionStartUncertain {
            execution_id: "execution-1".to_owned(),
        });
        assert_eq!(uncertain.status, StatusCode::CONFLICT);
        assert_eq!(uncertain.code, "execution_start_uncertain");
    }
}
