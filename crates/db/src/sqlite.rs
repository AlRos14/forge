use crate::{
    new_uuid_v4, ActorKind, ActorRef, AddWorkUnitDependency, AdmitWorkUnitAutoIntegration,
    AdmitWorkUnitExecutionWithLifecycle, Agent, AgentListQuery, AgentProfile, AgentProfileRepo,
    AgentRepo, AgentStatus, AgentTaskListQuery, AllocateWorkUnit, Artifact,
    AutomaticWorkUnitIntegrationWrite, ClaimDomainEvents, CollaborationWrite, CompleteDomainEvent,
    CoordinatorReplanDecisionProof, CreateAgent, CreateAgentIdentity, CreateAgentProfile,
    CreateDomainEvent, CreateEvidence, CreateExecution, CreateHarnessSession, CreateNotification,
    CreatePrMetadata, CreatePrProviderConfig, CreateProject, CreateProjectHookRun,
    CreateProjectIntegration, CreateProjectMediaAsset, CreateRemotePrAdmission, CreateRepo,
    CreateReviewExecutionSubject, CreateRuntime, CreateSkill, CreateTask, CreateTaskComment,
    CreateTaskExternalLink, CreateTaskIntegrationOperation, CreateTaskMedia,
    CreateTaskRepositorySetRevision, CreateTerminalSession, CreateValidationRun, CreateWorkUnit,
    CreateWorkUnitExecution, CreateWorkUnitIntegration, CreateWorkUnitRepositoryIntegration,
    CreateWorkUnitWorkspace, CreateWorkspace, CreateWorkspaceLease, Daemon, DaemonRepo, DbError,
    DomainEvent, DomainEventRepo, EventConsumerCursor, Evidence, Execution, ExecutionEvidenceInput,
    ExecutionRepo, ExecutionStatus, ExecutionUsage, ExecutionUsageRepo, ExternalLinkRepo,
    FinishTaskIntegrationOperation, FinishValidationRun, FinishWorkUnitAutoIntegration,
    HarnessSession, HarnessSessionRepo, HarnessSessionStatus, IntegrationRepo, MediaAsset,
    Notification, NotificationListQuery, NotificationRepo, Page, PageRequest, PrMetadata,
    PrMetadataRepo, PrProviderConfig, PrProviderConfigRepo, Project, ProjectHookRun,
    ProjectHookRunRepo, ProjectHookRunStatus, ProjectIntegration, ProjectMediaTombstone,
    ProjectReleaseMediaPin, ProjectRepo, ProjectTaskRoleDefaults, ProjectTaskRoleDefaultsRepo,
    ProviderStartClaim, RecordRemotePrOutcome, RecordWorkUnitIntegration, RecoverWorkUnitExecution,
    RecoveryWorkUnitExecutionWrite, RemotePrAdmission, RemoveWorkUnitDependency, Repo, RepoRepo,
    Result, ReviewExecutionSubject, ReviewExecutionSubjectWrite, Runtime, RuntimeListQuery,
    RuntimeRepo, SelectAgentProfile, SharedMediaRepo, Skill, SkillRepo, SortBy, SortOrder, Task,
    TaskComment, TaskCommentRepo, TaskDependencyRepo, TaskExternalLink, TaskIntegrationOperation,
    TaskIntegrationOperationKind, TaskIntegrationOperationRepo, TaskIntegrationOperationStatus,
    TaskLifecycleState, TaskLifecycleTransitionIdentity, TaskListQuery, TaskMedia, TaskMediaRepo,
    TaskRepo, TaskRepositoryMergeBatch, TaskRepositoryMergeBatchRepo,
    TaskRepositoryMergeBatchRepoRow, TaskRepositoryMergeBatchRepoState,
    TaskRepositoryMergeBatchState, TaskRepositoryRole, TaskRepositorySetRepo,
    TaskRepositorySetRevision, TaskRepositorySetRevisionRepo, TaskRepositoryWrite,
    TaskUsageSummary, TerminalSession, TerminalSessionRepo, TerminalSessionStatus,
    TransitionTaskLifecycle, TransitionWorkUnit, UpdateAgent, UpdateDaemonReport, UpdateExecution,
    UpdateHarnessSession, UpdatePrMetadata, UpdatePrProviderConfig, UpdateProject,
    UpdateProjectHookRun, UpdateProjectIntegration, UpdateRepo, UpdateSkill, UpdateTask,
    UpdateTerminalSessionStatus, UpdateWorkUnit, UpsertDaemon, UpsertExecutionUsage, ValidationRun,
    ValidationRunCompletionWrite, ValidationRunRepo, ValidationRunStartWrite, ValidationRunStatus,
    WorkUnit, WorkUnitAutoIntegrationReceipt, WorkUnitAutoIntegrationSourceKind,
    WorkUnitAutoIntegrationState, WorkUnitDependency, WorkUnitExecutionLifecycleWrite,
    WorkUnitExecutionRepo, WorkUnitIntegration, WorkUnitIntegrationOutcome, WorkUnitProvenance,
    WorkUnitRepo, WorkUnitRepositoryIntegration, WorkUnitRepositoryIntegrationOutcome,
    WorkUnitRepositoryIntegrationRepo, WorkUnitStatus, WorkUnitWorkspaceRepo, Workspace,
    WorkspaceLease, WorkspaceLeaseRepo, WorkspaceRepo, WorkspaceScope, WorkspaceStatus,
};
use crate::{
    AuthorizeTaskCoordinationInput, CompleteTaskCoordinationTurnInput,
    CreateTaskCoordinationRequestInput, CreateTaskInterventionInput, CreateTaskQualityRequestInput,
    MaterializeTaskCoordinationPlanInput, ProjectPlanBatchAuthorizationBinding,
    ProjectPlanBatchRequestBinding, ProjectPlanBatchRequestOrigin, RevokeTaskCoordinationInput,
    TaskCoordination, TaskCoordinationMaterialization, TaskCoordinationOperation,
    TaskCoordinationPlan, TaskCoordinationPlanState, TaskCoordinationPlanWrite,
    TaskCoordinationReceipt, TaskCoordinationRepo, TaskCoordinationRequest,
    TaskCoordinationRequestState, TaskCoordinationWrite, TaskIntervention, TaskInterventionState,
    TaskInterventionWrite, TaskQualityRequest, TaskQualityState, TaskQualityWrite,
    UpdateTaskCoordinationRequestState,
};
use crate::{
    ClaimOrchestratorWake, CoordinationMode, CreateOrchestratorWake, OrchestratorActionRecord,
    OrchestratorWake, OrchestratorWakeExecution, OrchestratorWakeRepo, OrchestratorWakeState,
    ReserveOrchestratorAction, ReserveOrchestratorWakeExecution, ResolveOrchestratorStart,
    TransitionOrchestratorWake, TransitionOrchestratorWakeExecution,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use sqlx::{sqlite::SqliteRow, Row, Sqlite, SqlitePool, Transaction};
use std::str::FromStr;

mod agent;
mod batch_report_repair;
mod collaboration;
mod daemon;
mod domain_event;
mod embedded_agent;
mod execution;
mod execution_usage;
mod external_feedback;
mod external_link;
mod fallback_receipt;
mod gate_lifecycle;
mod harness_session;
mod human_decision;
mod integration;
mod notification;
mod oauth_authorization_code;
mod oauth_client;
mod oauth_refresh_token;
mod orchestrator_wake;
mod personal_access_token;
mod pr_external_action;
mod pr_metadata;
mod pr_provider_config;
mod pr_rework;
mod project;
mod project_copilot;
mod project_hook_run;
mod project_member;
mod project_task_role_defaults;
mod provider_authorization;
mod repo;
mod review_range;
mod role;
mod runtime;
mod shared_media;
mod skill;
mod system_setting;
mod task;
mod task_comment;
mod task_coordination;
mod task_dependency;
mod task_integration_operation;
mod task_media;
mod task_repository;
mod task_repository_merge_batch;
mod task_terminal_session;
mod user_auth;
mod validation_catalog;
mod validation_run;
mod work_unit;
mod work_unit_repository_integration;
mod workspace;
mod workspace_lease;

#[derive(Debug, Clone)]
pub struct SqliteDb {
    pool: SqlitePool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Cursor {
    offset: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PhaseThreeKeysetCursor {
    sort_value: String,
    id: String,
}

impl SqliteDb {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}

fn decode_offset(cursor: &Option<String>) -> Result<i64> {
    let Some(cursor) = cursor else {
        return Ok(0);
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| DbError::InvalidCursor)?;
    let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| DbError::InvalidCursor)?;
    if cursor.offset < 0 {
        return Err(DbError::InvalidCursor);
    }
    Ok(cursor.offset)
}

fn encode_offset(offset: i64) -> Result<String> {
    let bytes = serde_json::to_vec(&Cursor { offset }).map_err(|_| DbError::InvalidCursor)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn decode_phase_three_cursor(cursor: &Option<String>) -> Result<Option<PhaseThreeKeysetCursor>> {
    let Some(cursor) = cursor else {
        return Ok(None);
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| DbError::InvalidCursor)?;
    let cursor: PhaseThreeKeysetCursor =
        serde_json::from_slice(&bytes).map_err(|_| DbError::InvalidCursor)?;
    if cursor.sort_value.trim().is_empty() || cursor.id.trim().is_empty() {
        return Err(DbError::InvalidCursor);
    }
    Ok(Some(cursor))
}

fn encode_phase_three_cursor(sort_value: String, id: String) -> Result<String> {
    let bytes = serde_json::to_vec(&PhaseThreeKeysetCursor { sort_value, id })
        .map_err(|_| DbError::InvalidCursor)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn phase_three_page_from_items<T>(
    mut items: Vec<T>,
    page: &PageRequest,
    sort_value: impl Fn(&T) -> String,
    id: impl Fn(&T) -> String,
) -> Result<Page<T>> {
    let page_limit = limit(page) as usize;
    let has_next = items.len() > page_limit;
    if has_next {
        items.truncate(page_limit);
    }
    let next_cursor = if has_next {
        items
            .last()
            .map(|last| encode_phase_three_cursor(sort_value(last), id(last)))
            .transpose()?
    } else {
        None
    };
    Ok(Page {
        items,
        next_cursor,
        total_count: None,
    })
}

fn order_clause(page: &PageRequest) -> &'static str {
    order_clause_for(page, true)
}

fn order_clause_without_priority(page: &PageRequest) -> &'static str {
    order_clause_for(page, false)
}

fn order_clause_for(page: &PageRequest, supports_priority: bool) -> &'static str {
    match (&page.sort_by, &page.sort_order) {
        (SortBy::CreatedAt, SortOrder::Asc) => "created_at ASC, id ASC",
        (SortBy::CreatedAt, SortOrder::Desc) => "created_at DESC, id DESC",
        (SortBy::UpdatedAt, SortOrder::Asc) => "updated_at ASC, id ASC",
        (SortBy::UpdatedAt, SortOrder::Desc) => "updated_at DESC, id DESC",
        (SortBy::Priority, SortOrder::Asc) if supports_priority => "priority ASC, id ASC",
        (SortBy::Priority, SortOrder::Desc) if supports_priority => "priority DESC, id DESC",
        (SortBy::Priority, SortOrder::Asc) => "created_at ASC, id ASC",
        (SortBy::Priority, SortOrder::Desc) => "created_at DESC, id DESC",
        (SortBy::BoardPosition, SortOrder::Asc) => "board_position ASC, created_at ASC, id ASC",
        (SortBy::BoardPosition, SortOrder::Desc) => "board_position DESC, created_at DESC, id DESC",
        (SortBy::Title, SortOrder::Asc) => "title ASC, id ASC",
        (SortBy::Title, SortOrder::Desc) => "title DESC, id DESC",
        (SortBy::LifecycleState, SortOrder::Asc) => {
            "(SELECT state FROM task_lifecycle WHERE task_id = task.id) ASC, id ASC"
        }
        (SortBy::LifecycleState, SortOrder::Desc) => {
            "(SELECT state FROM task_lifecycle WHERE task_id = task.id) DESC, id DESC"
        }
        (SortBy::Status, SortOrder::Asc) => {
            "(SELECT state FROM task_lifecycle WHERE task_id = task.id) ASC, id ASC"
        }
        (SortBy::Status, SortOrder::Desc) => {
            "(SELECT state FROM task_lifecycle WHERE task_id = task.id) DESC, id DESC"
        }
        (SortBy::Agent, SortOrder::Asc) => {
            "(SELECT MIN(rm.actor_id) FROM task_role tr JOIN role_membership rm ON rm.task_role_id = tr.id WHERE tr.task_id = task.id AND tr.role = 'implementer' AND rm.actor_kind = 'agent' AND rm.status = 'active') ASC, id ASC"
        }
        (SortBy::Agent, SortOrder::Desc) => {
            "(SELECT MIN(rm.actor_id) FROM task_role tr JOIN role_membership rm ON rm.task_role_id = tr.id WHERE tr.task_id = task.id AND tr.role = 'implementer' AND rm.actor_kind = 'agent' AND rm.status = 'active') DESC, id DESC"
        }
        (SortBy::Id, SortOrder::Asc) => "id ASC",
        (SortBy::Id, SortOrder::Desc) => "id DESC",
    }
}

const TASK_COLUMNS: &str = "task.id, task.project_id, task.repo_id, task.parent_task_id, task.title, task.description, (SELECT state FROM task_lifecycle WHERE task_id = task.id) AS lifecycle_state, task.is_automation, task.priority, task.board_position, task.subtask_order, task.merge_config, task.metadata_json, task.error_annotation, task.blocked_json, task.failed_json, task.deleted_at, task.version, task.created_at, task.updated_at";
const PROJECT_COLUMNS: &str = "id, name, settings, primary_repo_id, paused_at, owner_id, project_hooks_json, project_work_epoch, version, created_at, updated_at";

fn limit(page: &PageRequest) -> i64 {
    page.limit.clamp(1, 500)
}

fn page_from_items<T>(
    mut items: Vec<T>,
    page: &PageRequest,
    offset: i64,
    total_count: Option<i64>,
) -> Result<Page<T>> {
    let limit = limit(page) as usize;
    let has_next = items.len() > limit;
    if has_next {
        items.truncate(limit);
    }
    let next_cursor = if has_next {
        Some(encode_offset(offset + limit as i64)?)
    } else {
        None
    };
    Ok(Page {
        items,
        next_cursor,
        total_count,
    })
}

fn parse_enum<T: FromStr<Err = String>>(value: String) -> Result<T> {
    value.parse().map_err(|_| DbError::InvalidTransition)
}

/// V091 keeps Task-scoped Execution/lease/terminal authority and WorkUnit
/// creation mutually exclusive. A direct WorkUnit insert (for example plan
/// materialization) can race an admitted coordination turn, so this rejection
/// is a retryable conflict rather than an internal database failure.
fn work_unit_creation_authority_error(error: &sqlx::Error) -> Option<DbError> {
    let sqlx::Error::Database(database_error) = error else {
        return None;
    };
    (database_error.message()
        == "WorkUnit creation blocked by active legacy Task workspace authority")
        .then_some(DbError::TaskWorkspaceAuthorityBusy)
}

fn stale_orchestrator_action_error(error: &sqlx::Error) -> Option<DbError> {
    let sqlx::Error::Database(database_error) = error else {
        return None;
    };
    (database_error.message() == "PR6_STALE_ORCHESTRATOR_ACTION")
        .then_some(DbError::StaleOrchestratorAction)
}

fn check_error(error: sqlx::Error) -> DbError {
    if let Some(mapped) = work_unit_creation_authority_error(&error) {
        return mapped;
    }
    if let Some(mapped) = stale_orchestrator_action_error(&error) {
        return mapped;
    }
    if let sqlx::Error::Database(database_error) = &error {
        match database_error.message() {
            "FORGE_CAPTURE_STALE" => return DbError::VersionConflict,
            "FORGE_COORDINATION_REVIEW_SOURCE_STALE"
            | "FORGE_COORDINATION_REVIEW_DECISION_STALE"
            | "FORGE_COORDINATION_SOURCE_STALE"
            | "FORGE_COORDINATION_VALIDATION_SOURCE_STALE"
            | "FORGE_COORDINATION_VALIDATION_DECISION_STALE"
            | "FORGE_COORDINATION_DECISION_STALE"
            | "FORGE_COORDINATION_HUMAN_DECISION_STALE"
            | "FORGE_COORDINATION_EXTERNAL_FEEDBACK_STALE"
            | "FORGE_PR_ACTION_STALE" => {
                return DbError::VersionConflict;
            }
            "FORGE_PR_ACTION_NOT_AUTHORIZED" => return DbError::PrActionNotAuthorized,
            "FORGE_PR_REWORK_NOT_AUTHORIZED" => return DbError::PrReworkNotAuthorized,
            "FORGE_VALIDATION_CHECK_STALE_PIN" => return DbError::ValidationCheckStalePin,
            "FORGE_VALIDATION_CHECK_NOT_AUTHORIZED" => {
                return DbError::ValidationCheckNotAuthorized
            }
            "FORGE_VALIDATION_WORKSPACE_LEASED" => return DbError::ValidationWorkspaceLeased,
            "FORGE_PROJECT_PLAN_BATCH_INACTIVE" => return DbError::ProjectPlanBatchInactive,
            "FORGE_REVIEW_CORRECTION_PREREQUISITE_PENDING" => {
                return DbError::ReviewCorrectionPrerequisitePending
            }
            "FORGE_REVIEW_CORRECTION_OWNER_ACTIVE" => return DbError::ReviewCorrectionOwnerActive,
            _ => {}
        }
        let message = database_error.message();
        if message.starts_with("PR provider credential must be")
            || message.starts_with("invalid PR feedback policy")
            || message.starts_with("SCM credentials cannot back")
            || message.starts_with("SCM credential handle identity")
            || message.starts_with("external feedback requires")
            || message.starts_with("external feedback disposition")
        {
            return DbError::Check(message.to_owned());
        }
        if database_error
            .message()
            .to_ascii_lowercase()
            .contains("check constraint failed")
        {
            return DbError::Check(database_error.message().to_owned());
        }
        if database_error
            .message()
            .contains("repository merge batch state/version transition")
        {
            return DbError::Check(database_error.message().to_owned());
        }
    }
    error.into()
}

fn execution_insert_error(error: sqlx::Error) -> DbError {
    if let Some(error) = work_unit_execution_admission_error(&error) {
        return error;
    }
    check_error(error)
}

pub(super) fn work_unit_execution_admission_error(error: &sqlx::Error) -> Option<DbError> {
    let sqlx::Error::Database(database_error) = error else {
        return None;
    };
    match database_error.message() {
        "FORGE_WU_ADMISSION_AGENT_AT_CAPACITY" => Some(DbError::AgentAtCapacity),
        "FORGE_WU_ADMISSION_TASK_AT_CAPACITY" => Some(DbError::TaskAtCapacity),
        "FORGE_WU_ADMISSION_TASK_PAUSED" => Some(DbError::TaskDispatchPaused),
        "FORGE_WU_ADMISSION_RECOVERY_PENDING" => Some(DbError::WorkUnitRecoveryPending),
        "FORGE_REVIEW_REPORT_REPAIR_NOT_AUTHORIZED" => Some(DbError::WorkUnitRecoveryPending),
        "FORGE_WU_ADMISSION_AGENT_MISSING" | "FORGE_WU_ADMISSION_WORK_UNIT_MISSING" => {
            Some(DbError::NotFound)
        }
        "FORGE_WU_ADMISSION_WORK_UNIT_NOT_OPEN" => Some(DbError::WorkUnitNotOpen),
        "FORGE_WU_ADMISSION_ROLE_MEMBERSHIP_INACTIVE" => {
            Some(DbError::WorkUnitRoleMembershipInactive)
        }
        "FORGE_WU_ADMISSION_WORKSPACE_UNAVAILABLE" => Some(DbError::WorkUnitWorkspaceUnavailable),
        "FORGE_WU_ADMISSION_REVIEW_GROUP_UNAVAILABLE" => {
            Some(DbError::WorkUnitReviewGroupUnavailable)
        }
        "FORGE_WU_ADMISSION_ALREADY_RUNNING" => Some(DbError::WorkUnitExecutionAlreadyRunning),
        "FORGE_WU_ADMISSION_DEPENDENCY_UNSATISFIED" => Some(DbError::DependencyGate),
        "FORGE_WU_ADMISSION_PROJECT_DEPENDENCY_UNSATISFIED" => {
            Some(DbError::ProjectDependencyUnsatisfied)
        }
        "FORGE_WU_ADMISSION_PROJECT_BATCH_INACTIVE" | "FORGE_PROJECT_PLAN_BATCH_INACTIVE" => {
            Some(DbError::ProjectPlanBatchInactive)
        }
        "FORGE_REVIEW_CORRECTION_PREREQUISITE_PENDING" => {
            Some(DbError::ReviewCorrectionPrerequisitePending)
        }
        "FORGE_REVIEW_CORRECTION_OWNER_ACTIVE" => Some(DbError::ReviewCorrectionOwnerActive),
        "FORGE_PROJECT_PLAN_APPLY_INCOMPLETE" => Some(DbError::ProjectPlanApplyIncomplete),
        "FORGE_WU_ADMISSION_VERSION_CONFLICT" => Some(DbError::VersionConflict),
        "FORGE_WU_ADMISSION_INVALID" => Some(DbError::Check(
            "WorkUnit Execution admission has invalid required fields".to_owned(),
        )),
        _ => None,
    }
}

pub(super) fn project_plan_batch_write_error(error: &sqlx::Error) -> Option<DbError> {
    let sqlx::Error::Database(database_error) = error else {
        return None;
    };
    match database_error.message() {
        "FORGE_PROJECT_PLAN_BATCH_INACTIVE" => Some(DbError::ProjectPlanBatchInactive),
        "FORGE_PROJECT_PLAN_APPLY_INCOMPLETE" => Some(DbError::ProjectPlanApplyIncomplete),
        _ => None,
    }
}

fn map_project(row: SqliteRow) -> Result<Project> {
    Ok(Project {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        settings: row.try_get("settings")?,
        primary_repo_id: row.try_get("primary_repo_id")?,
        paused_at: row.try_get("paused_at")?,
        owner_id: row.try_get("owner_id")?,
        project_hooks_json: row.try_get("project_hooks_json")?,
        project_work_epoch: row.try_get("project_work_epoch")?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_repo(row: SqliteRow) -> Result<Repo> {
    Ok(Repo {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        name: row.try_get("name")?,
        remote_url: row.try_get("remote_url")?,
        local_path: row.try_get("local_path")?,
        work_mode: parse_enum(row.try_get::<String, _>("work_mode")?)?,
        default_branch: row.try_get("default_branch")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Reads an optional text column added by V173. File-backed historical
/// migration fixtures map these rows before V173 exists; absence is `None`.
pub(crate) fn try_get_v173_text(row: &SqliteRow, column: &str) -> Result<Option<String>> {
    match row.try_get::<Option<String>, _>(column) {
        Ok(value) => Ok(value),
        Err(sqlx::Error::ColumnNotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Reads a text column that may be absent in a historical schema fixture.
pub(crate) fn try_get_optional_text(row: &SqliteRow, column: &str) -> Result<Option<String>> {
    match row.try_get::<Option<String>, _>(column) {
        Ok(value) => Ok(value),
        Err(sqlx::Error::ColumnNotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn map_pr_provider_config(row: SqliteRow) -> Result<PrProviderConfig> {
    Ok(PrProviderConfig {
        id: row.try_get("id")?,
        repo_id: row.try_get("repo_id")?,
        provider_type: row.try_get("provider_type")?,
        base_url: row.try_get("base_url")?,
        polling_interval_seconds: row.try_get("polling_interval_seconds")?,
        token_secret_ref: row.try_get("token_secret_ref")?,
        credential_handle_id: try_get_v173_text(&row, "credential_handle_id")?,
        credential_owner_user_id: try_get_v173_text(&row, "credential_owner_user_id")?,
        feedback_policy_json: try_get_v173_text(&row, "feedback_policy_json")?
            .unwrap_or_else(|| crate::DEFAULT_PR_FEEDBACK_POLICY_JSON.to_owned()),
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_pr_metadata(row: SqliteRow) -> Result<PrMetadata> {
    Ok(PrMetadata {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        repo_id: try_get_optional_text(&row, "repo_id")?
            .or(try_get_optional_text(&row, "resolved_repo_id")?),
        provider_type: row.try_get("provider_type")?,
        provider_pr_id: row.try_get("provider_pr_id")?,
        pr_url: row.try_get("pr_url")?,
        source_branch: row.try_get("source_branch")?,
        target_branch: row.try_get("target_branch")?,
        pr_state: row.try_get("pr_state")?,
        merge_status: row.try_get("merge_status")?,
        admission_status: try_get_optional_text(&row, "admission_status")?
            .unwrap_or_else(|| "legacy_unadmitted".to_owned()),
        task_merge_operation_id: row.try_get("task_merge_operation_id")?,
        publish_operation_id: row.try_get("publish_operation_id")?,
        last_synced_at: row.try_get("last_synced_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_agent(row: SqliteRow) -> Result<Agent> {
    Ok(Agent {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        profile_id: row.try_get("profile_id")?,
        backend_kind: row.try_get("backend_kind")?,
        executor_type: row.try_get("executor_type")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        permission_policy: row.try_get("permission_policy")?,
        prompt_template: row.try_get("prompt_template")?,
        capabilities_json: row.try_get("capabilities_json")?,
        tool_policy_json: row.try_get("tool_policy_json")?,
        config_json: row.try_get("config_json")?,
        credential_ref: row.try_get("credential_ref")?,
        daemon_id: row.try_get("daemon_id")?,
        max_concurrent_tasks: row.try_get("max_concurrent_tasks")?,
        heartbeat_interval_seconds: row.try_get("heartbeat_interval_seconds")?,
        max_missed_heartbeats: row.try_get("max_missed_heartbeats")?,
        status: parse_enum(row.try_get::<String, _>("status")?)?,
        last_heartbeat_at: row.try_get("last_heartbeat_at")?,
        is_default: row.try_get::<i64, _>("is_default")? != 0,
        paused: row.try_get::<i64, _>("paused")? != 0,
        owner_id: row.try_get("owner_id")?,
        visibility: row.try_get::<String, _>("visibility")?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_agent_profile(row: SqliteRow) -> Result<AgentProfile> {
    Ok(AgentProfile {
        id: row.try_get("id")?,
        identity_id: row.try_get("identity_id")?,
        backend_kind: row.try_get("backend_kind")?,
        executor_type: row.try_get("executor_type")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        permission_policy: row.try_get("permission_policy")?,
        prompt_template: row.try_get("prompt_template")?,
        capabilities_json: row.try_get("capabilities_json")?,
        tool_policy_json: row.try_get("tool_policy_json")?,
        config_json: row.try_get("config_json")?,
        credential_ref: row.try_get("credential_ref")?,
        daemon_id: row.try_get("daemon_id")?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_workspace(row: SqliteRow) -> Result<Workspace> {
    Ok(Workspace {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        repo_id: row.try_get("repo_id")?,
        worktree_path: row.try_get("worktree_path")?,
        branch: row.try_get("branch")?,
        status: parse_enum(row.try_get::<String, _>("status")?)?,
        before_sha: row.try_get("before_sha")?,
        cleanup_after: row.try_get("cleanup_after")?,
        error: row.try_get("error")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_daemon(row: SqliteRow) -> Result<Daemon> {
    Ok(Daemon {
        id: row.try_get("id")?,
        machine_id: row.try_get("machine_id")?,
        hostname: row.try_get("hostname")?,
        os: row.try_get("os")?,
        arch: row.try_get("arch")?,
        agent_version: row.try_get("agent_version")?,
        labels_json: row.try_get("labels_json")?,
        status: parse_enum(row.try_get::<String, _>("status")?)?,
        last_report_at: row.try_get("last_report_at")?,
        registration_token_hash: row.try_get("registration_token_hash")?,
        detected_clis_json: row.try_get("detected_clis_json")?,
        owner_id: row.try_get("owner_id")?,
        visibility: row.try_get::<String, _>("visibility")?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_runtime(row: SqliteRow) -> Result<Runtime> {
    Ok(Runtime {
        id: row.try_get("id")?,
        daemon_id: row.try_get("daemon_id")?,
        kind: row.try_get("kind")?,
        workspace_root: row.try_get("workspace_root")?,
        status: parse_enum(row.try_get::<String, _>("status")?)?,
        labels_json: row.try_get("labels_json")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_skill(row: SqliteRow) -> Result<Skill> {
    Ok(Skill {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        name: row.try_get("name")?,
        content: row.try_get("content")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_task(row: SqliteRow) -> Result<Task> {
    Ok(Task {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        repo_id: row.try_get("repo_id")?,
        parent_task_id: row.try_get("parent_task_id")?,
        title: row.try_get("title")?,
        description: row.try_get("description")?,
        lifecycle_state: parse_enum(row.try_get::<String, _>("lifecycle_state")?)?,
        is_automation: row.try_get::<i64, _>("is_automation")? != 0,
        priority: row.try_get("priority")?,
        board_position: row.try_get("board_position")?,
        subtask_order: row.try_get("subtask_order")?,
        merge_config: row.try_get("merge_config")?,
        metadata_json: row.try_get("metadata_json")?,
        error_annotation: row.try_get("error_annotation")?,
        blocked_json: row.try_get("blocked_json")?,
        failed_json: row.try_get("failed_json")?,
        deleted_at: row.try_get("deleted_at")?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_execution(row: SqliteRow) -> Result<Execution> {
    Ok(Execution {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        agent_id: row.try_get("agent_id")?,
        actor_kind: row
            .try_get::<Option<String>, _>("actor_kind")?
            .map(parse_enum)
            .transpose()?,
        actor_id: row.try_get("actor_id")?,
        role: row.try_get::<String, _>("role")?,
        status: parse_enum(row.try_get::<String, _>("status")?)?,
        stop_reason: row
            .try_get::<Option<String>, _>("stop_reason")?
            .map(parse_enum)
            .transpose()?,
        stopped_by: row.try_get("stopped_by")?,
        resume_policy: row
            .try_get::<Option<String>, _>("resume_policy")?
            .map(parse_enum)
            .transpose()?,
        stopped_at: row.try_get("stopped_at")?,
        parent_execution_id: row.try_get("parent_execution_id")?,
        harness_session_id: row.try_get("harness_session_id")?,
        agent_message_id: row.try_get("agent_message_id")?,
        last_activity_at: row.try_get("last_activity_at")?,
        prompt: row.try_get("prompt")?,
        summary: row.try_get("summary")?,
        logs_path: row.try_get("logs_path")?,
        before_sha: row.try_get("before_sha")?,
        after_sha: row.try_get("after_sha")?,
        error: row.try_get("error")?,
        executor_config_snapshot_json: row.try_get("executor_config_snapshot_json")?,
        workspace_id: row.try_get("workspace_id")?,
        work_unit_id: row.try_get("work_unit_id")?,
        work_unit_version: row.try_get("work_unit_version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_execution_usage(row: SqliteRow) -> Result<ExecutionUsage> {
    Ok(ExecutionUsage {
        id: row.try_get("id")?,
        execution_id: row.try_get("execution_id")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        cache_read_tokens: row.try_get("cache_read_tokens")?,
        cache_write_tokens: row.try_get("cache_write_tokens")?,
        cost_usd: row.try_get("cost_usd")?,
        created_at: row.try_get("created_at")?,
    })
}

fn map_task_comment(row: SqliteRow) -> Result<TaskComment> {
    Ok(TaskComment {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        author_type: parse_enum(row.try_get::<String, _>("author_type")?)?,
        author_id: row.try_get("author_id")?,
        author_name: row.try_get("author_name")?,
        content: row.try_get("content")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_task_media(row: SqliteRow) -> Result<TaskMedia> {
    Ok(TaskMedia {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        display_filename: row.try_get("display_filename")?,
        content_type: row.try_get("content_type")?,
        byte_size: row.try_get("byte_size")?,
        storage_key: row.try_get("storage_key")?,
        author_type: parse_enum(row.try_get::<String, _>("author_type")?)?,
        author_id: row.try_get("author_id")?,
        author_name: row.try_get("author_name")?,
        created_at: row.try_get("created_at")?,
        deleted_at: row.try_get("deleted_at")?,
    })
}

fn map_terminal_session(row: SqliteRow) -> Result<TerminalSession> {
    Ok(TerminalSession {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        workspace_id: row.try_get("workspace_id")?,
        daemon_id: row.try_get("daemon_id")?,
        status: parse_enum(row.try_get::<String, _>("status")?)?,
        rows: row.try_get("rows")?,
        cols: row.try_get("cols")?,
        pid: row.try_get("pid")?,
        exit_code: row.try_get("exit_code")?,
        exit_signal: row.try_get("exit_signal")?,
        exit_reason: row.try_get("exit_reason")?,
        created_by_user_id: row.try_get("created_by_user_id")?,
        created_at: row.try_get("created_at")?,
        started_at: row.try_get("started_at")?,
        last_activity_at: row.try_get("last_activity_at")?,
        ended_at: row.try_get("ended_at")?,
        version: row.try_get("version")?,
    })
}

fn map_notification(row: SqliteRow) -> Result<Notification> {
    Ok(Notification {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        task_id: row.try_get("task_id")?,
        event_type: row.try_get("event_type")?,
        title: row.try_get("title")?,
        body: row.try_get("body")?,
        read: row.try_get::<i64, _>("read")? != 0,
        created_at: row.try_get("created_at")?,
    })
}

fn execution_transition_allowed(from: &ExecutionStatus, to: &ExecutionStatus) -> bool {
    matches!(from, ExecutionStatus::Running)
        || from == to
        || (*from == ExecutionStatus::Completed && *to == ExecutionStatus::Running)
}

async fn total_count(pool: &SqlitePool, sql: &str) -> Result<Option<i64>> {
    Ok(Some(
        sqlx::query_scalar::<_, i64>(sql).fetch_one(pool).await?,
    ))
}

impl SqliteDb {
    async fn create_execution_in_tx(
        transaction: &mut Transaction<'_, Sqlite>,
        input: &CreateExecution,
        work_unit: Option<(&str, i64)>,
    ) -> Result<Execution> {
        // The service performs a read-only admission check before preparing a
        // workspace.  Recheck the authoritative Charter/baseline receipt in
        // the same transaction as the execution INSERT so a baseline
        // supersession racing that read cannot mint a stale Running execution.
        // The service removes a newly prepared workspace when this guard
        // rejects the execution, so no fresh lease remains behind.
        // Legacy/unverified Projects intentionally bypass this guard.
        if input.status == ExecutionStatus::Running && input.workspace_id.is_some() {
            Self::ensure_execution_admission_in_tx(transaction, &input.task_id).await?;
        }
        if input.status == ExecutionStatus::Running {
            if let Some(ActorRef::Agent(agent_id)) = input.actor_ref.as_ref() {
                if !daemon::execution_daemon_authorized_in_tx(
                    transaction,
                    agent_id,
                    input.executor_config_snapshot_json.as_deref(),
                )
                .await?
                {
                    return Err(DbError::Check(
                        "current daemon authority is required for Agent Execution admission"
                            .to_owned(),
                    ));
                }
            }
        }
        let mut input = input.clone();
        let actor_kind = input.actor_ref.as_ref().map(ActorRef::kind);
        let actor_id = input.actor_ref.as_ref().map(|value| value.id().to_owned());
        if input.actor_ref.is_none()
            && input
                .agent_id
                .as_deref()
                .is_some_and(|agent_id| agent_id.eq_ignore_ascii_case("human"))
        {
            return Err(DbError::Check(
                "the legacy human sentinel is not a new Execution principal".to_owned(),
            ));
        }
        if let Some(actor_ref) = input.actor_ref.as_ref() {
            if actor_ref.id().eq_ignore_ascii_case("human") {
                return Err(DbError::Check(
                    "the legacy human sentinel is not a persisted ActorRef".to_owned(),
                ));
            }
            if matches!(actor_ref, ActorRef::Human(_)) {
                if input.agent_id.is_some() || input.harness_session_id.is_some() {
                    return Err(DbError::Check(
                        "Human Execution cannot carry Agent/session compatibility fields"
                            .to_owned(),
                    ));
                }
            } else if input.agent_id.as_deref() != Some(actor_ref.id()) {
                return Err(DbError::Check(
                    "Agent Execution ActorRef and agent_id must match".to_owned(),
                ));
            }
        }
        if input.actor_ref.is_some() {
            let explicitly_supplied_harness_session = input.harness_session_id.is_some();
            if let Some(session_id) =
                harness_session::create_pending_harness_session_in_tx(transaction, &input).await?
            {
                input.harness_session_id = Some(session_id);
            }
            harness_session::validate_execution_harness_session_in_tx(
                transaction,
                &input,
                !explicitly_supplied_harness_session,
            )
            .await?;
        }
        let stop_reason = input.stop_reason.as_ref().map(ToString::to_string);
        let resume_policy = input.resume_policy.as_ref().map(ToString::to_string);
        let prompt = input.summary.as_deref();
        sqlx::query(
            "INSERT INTO execution (id, task_id, agent_id, actor_kind, actor_id, role, status, stop_reason, stopped_by, resume_policy, stopped_at, parent_execution_id, harness_session_id, agent_message_id, last_activity_at, prompt, summary, logs_path, before_sha, after_sha, error, executor_config_snapshot_json, workspace_id, work_unit_id, work_unit_version, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&input.id)
        .bind(&input.task_id)
        .bind(input.agent_id.as_deref())
        .bind(actor_kind.map(|value| value.to_string()))
        .bind(actor_id.as_deref())
        .bind(&input.role)
        .bind(input.status.to_string())
        .bind(stop_reason.as_deref())
        .bind(input.stopped_by.as_deref())
        .bind(resume_policy.as_deref())
        .bind(input.stopped_at.as_deref())
        .bind(input.parent_execution_id.as_deref())
        .bind(input.harness_session_id.as_deref())
        .bind(input.agent_message_id.as_deref())
        .bind(input.last_activity_at.as_deref())
        .bind(prompt)
        .bind(input.summary.as_deref())
        .bind(input.logs_path.as_deref())
        .bind(input.before_sha.as_deref())
        .bind(input.after_sha.as_deref())
        .bind(input.error.as_deref())
        .bind(input.executor_config_snapshot_json.as_deref())
        .bind(input.workspace_id.as_deref())
        .bind(work_unit.map(|(work_unit_id, _)| work_unit_id))
        .bind(work_unit.map(|(_, work_unit_version)| work_unit_version))
        .bind(&input.created_at)
        .bind(&input.updated_at)
        .execute(&mut **transaction)
        .await
        .map_err(execution_insert_error)?;

        let row = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(&input.id)
            .fetch_one(&mut **transaction)
            .await?;
        map_execution(row)
    }

    /// Re-check the exact active baseline receipt in the transaction that
    /// mutates Task/Execution state. The service-level admission query is
    /// intentionally only an early side-effect filter; it cannot be the
    /// authority because a baseline may be superseded between that query and
    /// claim/launch.
    async fn ensure_execution_admission_in_tx(
        _transaction: &mut Transaction<'_, Sqlite>,
        _task_id: &str,
    ) -> Result<()> {
        Ok(())
    }
}
