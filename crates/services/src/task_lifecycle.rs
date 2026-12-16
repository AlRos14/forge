//! Aggregate Task progress, persisted independently from actor activity.

use std::{collections::HashSet, sync::Arc};

use api_types::{Actor, SystemComponent};
use db::{
    new_uuid_v4, now_rfc3339, AgentRepo, CreateDomainEvent, DomainEventRepo, ExecutionRepo,
    GateEvaluationOutcome, GateRepo, PrMetadataRepo, PrReworkRepo, RepoRepo, SqliteDb, Task,
    TaskDispatch, TaskDispatchOperation, TaskDispatchState, TaskDispatchWrite,
    TaskIntegrationOperationRepo, TaskLifecycle, TaskLifecycleRepo, TaskLifecycleState,
    TaskLifecycleTransitionWrite, TaskRepo, TaskRepositoryMergeBatchRepo, TaskRepositorySetRepo,
    TransitionTaskDispatch, ValidationRunRepo, WorkUnitRepo, WorkUnitStatus, WorkUnitWorkspaceRepo,
    WorkspaceRepo, WorkspaceScopeKind, WorkspaceStatus,
};
use events::EventBus;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{DomainEventService, Result, ServiceError};

fn task_lifecycle_response(lifecycle: &TaskLifecycle) -> api_types::TaskLifecycleResponse {
    api_types::TaskLifecycleResponse {
        task_id: lifecycle.task_id.clone(),
        state: match lifecycle.state {
            TaskLifecycleState::Backlog => api_types::TaskLifecycleState::Backlog,
            TaskLifecycleState::Ready => api_types::TaskLifecycleState::Ready,
            TaskLifecycleState::Active => api_types::TaskLifecycleState::Active,
            TaskLifecycleState::Blocked => api_types::TaskLifecycleState::Blocked,
            TaskLifecycleState::ReadyToMerge => api_types::TaskLifecycleState::ReadyToMerge,
            TaskLifecycleState::Merging => api_types::TaskLifecycleState::Merging,
            TaskLifecycleState::Done => api_types::TaskLifecycleState::Done,
            TaskLifecycleState::Cancelled => api_types::TaskLifecycleState::Cancelled,
        },
        version: lifecycle.version,
        reason_kind: lifecycle.reason_kind.clone(),
        reason_ref: lifecycle.reason_ref.clone(),
        created_at: lifecycle.created_at.clone(),
        updated_at: lifecycle.updated_at.clone(),
    }
}

fn task_dispatch_response(dispatch: &TaskDispatch) -> api_types::TaskDispatchIntentResponse {
    api_types::TaskDispatchIntentResponse {
        task_id: dispatch.task_id.clone(),
        state: match dispatch.state {
            TaskDispatchState::Idle => api_types::TaskDispatchState::Idle,
            TaskDispatchState::Running => api_types::TaskDispatchState::Running,
            TaskDispatchState::Paused => api_types::TaskDispatchState::Paused,
            TaskDispatchState::Cancelled => api_types::TaskDispatchState::Cancelled,
        },
        version: dispatch.version,
        requested_by: match (
            dispatch.requested_by_kind.as_str(),
            dispatch.requested_by_id.as_deref(),
        ) {
            ("human", Some(id)) => Some(api_types::ActorRef::Human(id.to_owned())),
            ("agent", Some(id)) => Some(api_types::ActorRef::Agent(id.to_owned())),
            _ => None,
        },
        reason: dispatch.reason.clone(),
        created_at: dispatch.created_at.clone(),
        updated_at: dispatch.updated_at.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn task_dispatch_request_digest(
    task_id: &str,
    operation: TaskDispatchOperation,
    state: TaskDispatchState,
    expected_task_version: i64,
    expected_lifecycle_version: i64,
    requested_by_kind: &str,
    requested_by_id: &str,
    reason: &str,
) -> String {
    let mut hasher = Sha256::new();
    for component in [
        "forge.task-dispatch.v1".to_owned(),
        task_id.to_owned(),
        operation.to_string(),
        state.to_string(),
        expected_task_version.to_string(),
        expected_lifecycle_version.to_string(),
        requested_by_kind.to_owned(),
        requested_by_id.to_owned(),
        reason.to_owned(),
    ] {
        hasher.update((component.len() as u64).to_be_bytes());
        hasher.update(component.as_bytes());
    }
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone)]
pub enum LifecycleCause {
    Actor(Actor),
    GateEvaluation(String),
    Execution(String),
    ValidationRun(String),
    WorkUnit(String),
    MergeOperation(String),
    DomainEvent(String),
    System(SystemComponent),
    /// D3' same-PR rework pause (`reason_kind = pr_feedback_rework`). The exact
    /// persisted cause depends on the edge and is resolved from the durable
    /// `pr_rework_supersession` receipt: `Merging -> Blocked` is caused by its
    /// abandoned TaskMerge (`merge_operation`) and `Blocked -> Active` by its
    /// `pr.admission_superseded` event (`domain_event`). The caller must pass
    /// `reason_kind = pr_feedback_rework` and `reason_ref = supersession_id`.
    PrFeedbackRework {
        supersession_id: String,
    },
}

#[derive(Debug, Clone)]
pub struct TransitionLifecycleInput {
    pub task_id: String,
    pub expected_task_version: i64,
    pub to_state: TaskLifecycleState,
    pub cause: LifecycleCause,
    pub reason_kind: Option<String>,
    pub reason_ref: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct TaskLifecycleTransitionResult {
    pub task: Task,
    pub lifecycle: TaskLifecycle,
    pub transition: Option<TaskLifecycleTransitionWrite>,
}

#[derive(Clone)]
pub struct TaskLifecycleService {
    db: Arc<SqliteDb>,
    event_bus: Arc<EventBus>,
}

impl TaskLifecycleService {
    pub fn new(db: Arc<SqliteDb>, event_bus: Arc<EventBus>) -> Self {
        Self { db, event_bus }
    }

    pub async fn get(&self, task_id: &str) -> Result<Option<TaskLifecycle>> {
        Ok(TaskLifecycleRepo::get_task_lifecycle(&*self.db, task_id).await?)
    }

    pub async fn get_dispatch(&self, task_id: &str) -> Result<db::TaskDispatch> {
        TaskLifecycleRepo::get_task_dispatch(&*self.db, task_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("task dispatch", task_id.to_owned()))
    }

    /// Read-only launch readiness for one Task. It names every WorkUnit that
    /// cannot progress instead of selecting an arbitrary Actor or silently
    /// skipping unassigned scope.
    pub async fn launch_preflight(
        &self,
        task_id: &str,
    ) -> Result<api_types::TaskLaunchPreflightResponse> {
        let task = TaskRepo::get_by_id(&*self.db, task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", task_id.to_owned()))?;
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*self.db, &task.id)
            .await?
            .ok_or_else(|| ServiceError::not_found("task lifecycle", task.id.clone()))?;
        let dispatch = self.get_dispatch(&task.id).await?;
        let work_units = WorkUnitRepo::list_by_task(&*self.db, &task.id).await?;
        let review_barrier_messages =
            crate::review_range::barrier::pending_blocker_messages(&self.db, &task.id).await?;
        let recovery_required_work_units =
            ExecutionRepo::list_work_unit_recovery_required_candidates(&*self.db)
                .await?
                .into_iter()
                .filter_map(|execution| execution.work_unit_id)
                .collect::<HashSet<_>>();
        let mut blockers = Vec::new();
        let mut units = Vec::with_capacity(work_units.len());
        let mut fatal = false;
        if work_units.is_empty() {
            blockers.push(api_types::TaskLaunchBlockerResponse {
                code: "no_work_units".to_owned(),
                message: "Task has no prepared WorkUnit to dispatch".to_owned(),
                work_unit_id: None,
            });
            fatal = true;
        }
        let mut facts = self.db.task_work_unit_facts(task_id).await?;
        let missing = crate::validation_prerequisites::inspect(&self.db, task_id).await?;
        for unit in work_units {
            let facts = facts.remove(&unit.id).unwrap_or_default();
            let active_execution_ids = facts.running_ids;
            let dependencies = facts.dependencies;
            let integration_succeeded = facts.integrated;
            let unsatisfied_dependency_ids = dependencies
                .iter()
                .filter(|dependency| !dependency.satisfied)
                .map(|dependency| dependency.depends_on_work_unit_id.clone())
                .collect::<Vec<_>>();
            let awaiting_review_approval = if let (Some(gate_id), Some(line_id)) = (
                unit.review_approval_gate_id.as_deref(),
                unit.review_approval_line_id.as_deref(),
            ) {
                let current_approval: bool = sqlx::query_scalar(
                    "SELECT EXISTS (
                        SELECT 1 FROM work_unit_review_line line
                        JOIN gate gate ON gate.id = ? AND gate.task_id = line.task_id
                        JOIN gate_evaluation evaluation
                          ON evaluation.gate_id = gate.id AND evaluation.task_id = gate.task_id
                         AND evaluation.outcome = 'satisfied'
                         AND evaluation.policy_revision = gate.active_policy_revision
                        JOIN gate_evaluation_input input
                          ON input.evaluation_id = evaluation.id AND input.task_id = evaluation.task_id
                         AND input.input_kind = 'review_line' AND input.input_id = line.id
                         AND input.input_version = line.revision AND input.status = 'pass'
                        WHERE line.id = ? AND line.latest_verdict = 'pass'
                          AND line.current_result_execution_id IS NOT NULL
                          AND evaluation.id = (
                              SELECT latest.id FROM gate_evaluation latest
                              WHERE latest.gate_id = gate.id
                          ORDER BY latest.evaluated_at DESC, latest.id DESC LIMIT 1
                          )
                    )",
                )
                .bind(gate_id)
                .bind(line_id)
                .fetch_one(self.db.pool())
                .await?;
                !current_approval
            } else {
                false
            };
            // Closed work still exposes dependencies and approval evidence.
            // Never probe its runtime, workspace or reviewer eligibility.
            let (state, reason, blocker, allocation_eligible) = match unit.status {
                WorkUnitStatus::Cancelled => (
                    "cancelled",
                    Some("WorkUnit is cancelled".to_owned()),
                    None,
                    false,
                ),
                WorkUnitStatus::Completed
                    if unit.requires_integration && !integration_succeeded =>
                {
                    (
                        "awaiting_integration",
                        Some("completed result requires explicit integration".to_owned()),
                        None,
                        false,
                    )
                }
                WorkUnitStatus::Completed => ("completed", None, None, false),
                WorkUnitStatus::Open => {
                    let correction_barrier = crate::review_range::correction_barrier::pending(
                        &self.db,
                        &unit.task_id,
                        &unit.id,
                    )
                    .await?;
                    let mut executor_wait = None;
                    let (allocation_eligible, agent_unavailable) =
                        match unit.assigned_actor.as_ref() {
                            Some(db::ActorRef::Agent(agent_id)) => {
                                let active: i64 = sqlx::query_scalar(
                                    "SELECT EXISTS(
                                SELECT 1 FROM task_role tr
                                JOIN role_membership rm ON rm.task_role_id = tr.id
                                WHERE tr.task_id = ? AND tr.role = ?
                                  AND rm.actor_kind = 'agent' AND rm.actor_id = ?
                                  AND rm.status = 'active'
                            )",
                                )
                                .bind(&unit.task_id)
                                .bind(&unit.role)
                                .bind(agent_id)
                                .fetch_one(self.db.pool())
                                .await?;
                                let agent = AgentRepo::get_by_id(&*self.db, agent_id).await?;
                                if let Some(agent) = agent.as_ref() {
                                    let availability =
                            crate::executor_availability::work_unit_executor_availability_for_agent(
                                &self.db,
                                &unit,
                                agent,
                                chrono::Utc::now(),
                            )
                            .await?;
                                    if availability.blocks_readiness() {
                                        executor_wait = availability.reason();
                                    }
                                }
                                (
                                    active != 0,
                                    agent.is_none()
                                        || agent.as_ref().is_some_and(|agent| agent.paused),
                                )
                            }
                            Some(db::ActorRef::Human(user_id)) => {
                                let active: i64 = sqlx::query_scalar(
                                    "SELECT EXISTS(
                                SELECT 1 FROM task_role tr
                                JOIN role_membership rm ON rm.task_role_id = tr.id
                                WHERE tr.task_id = ? AND tr.role = ?
                                  AND rm.actor_kind = 'human' AND rm.actor_id = ?
                                  AND rm.status = 'active'
                            )",
                                )
                                .bind(&unit.task_id)
                                .bind(&unit.role)
                                .bind(user_id)
                                .fetch_one(self.db.pool())
                                .await?;
                                (active != 0, false)
                            }
                            None => (false, false),
                        };
                    let workspace_ready = if unit.requires_integration {
                        let workspaces =
                            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, &unit.id)
                                .await?;
                        match WorkspaceRepo::get_group_by_work_unit_id(&*self.db, &unit.id).await? {
                            None => {
                                workspaces.len() == 1
                                    && workspaces.first().is_some_and(|workspace| {
                                        workspace.status == WorkspaceStatus::Ready
                                    })
                            }
                            Some(group) => {
                                let repositories =
                                    TaskRepo::list_repositories(&*self.db, &unit.task_id).await?;
                                let selected =
                                    WorkUnitRepo::list_repository_ids(&*self.db, &unit.id).await?;
                                let expected = repositories
                                    .iter()
                                    .filter(|repository| {
                                        repository.role == db::TaskRepositoryRole::Context
                                            || (matches!(
                                                repository.role,
                                                db::TaskRepositoryRole::Primary
                                                    | db::TaskRepositoryRole::Affected
                                            ) && (selected.is_empty()
                                                || selected.contains(&repository.repo_id)))
                                    })
                                    .map(|repository| repository.repo_id.as_str())
                                    .collect::<HashSet<_>>();
                                if group.task_id != unit.task_id
                                    || group.work_unit_id != unit.id
                                    || expected.is_empty()
                                    || workspaces.len() != expected.len()
                                {
                                    false
                                } else {
                                    let mut actual = HashSet::new();
                                    let mut exact = true;
                                    for workspace in &workspaces {
                                        let scope = WorkUnitWorkspaceRepo::get_scope_by_id(
                                            &*self.db,
                                            &workspace.id,
                                        )
                                        .await?;
                                        if workspace.status != WorkspaceStatus::Ready
                                            || !expected.contains(workspace.repo_id.as_str())
                                            || !actual.insert(workspace.repo_id.as_str())
                                            || scope.as_ref().is_none_or(|scope| {
                                                scope.task_id != unit.task_id
                                                    || scope.kind != WorkspaceScopeKind::WorkUnit
                                                    || scope.work_unit_id.as_deref()
                                                        != Some(unit.id.as_str())
                                                    || scope.workspace_group_id.as_deref()
                                                        != Some(group.id.as_str())
                                            })
                                        {
                                            exact = false;
                                            break;
                                        }
                                    }
                                    exact && actual == expected
                                }
                            }
                        }
                    } else {
                        true
                    };
                    let has_result_requirement: i64 = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM work_unit_result_requirement WHERE work_unit_id = ?)",
            )
            .bind(&unit.id)
            .fetch_one(self.db.pool())
            .await?;
                    let result_available = if has_result_requirement != 0 {
                        crate::task_rework::result_requirement_available(&self.db, &unit.id).await?
                    } else {
                        true
                    };
                    let latest_execution_status: Option<String> = sqlx::query_scalar(
                        "SELECT status FROM execution WHERE work_unit_id = ?
                 ORDER BY created_at DESC, id DESC LIMIT 1",
                    )
                    .bind(&unit.id)
                    .fetch_optional(self.db.pool())
                    .await?;
                    let awaiting_acceptance = unit.status == WorkUnitStatus::Open
                        && active_execution_ids.is_empty()
                        && latest_execution_status.as_deref() == Some("completed");
                    let has_review_subject: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM work_unit_review_subject WHERE review_work_unit_id = ?)",
            )
            .bind(&unit.id)
            .fetch_one(self.db.pool())
            .await?;
                    let formal_review = crate::role_capabilities::task_role_name_has_capability(
                        &self.db,
                        &unit.task_id,
                        &unit.role,
                        api_types::TaskRoleCapability::FormalReview,
                    )
                    .await?;
                    // A range reviewer is ready while its checkpoint is active and
                    // its read-only WorkspaceGroup is prepared.
                    let frozen_range =
                        crate::work_unit_service::range_review::frozen_range(&self.db, &unit.id)
                            .await?;
                    let review_subject_ready = if let Some(frozen) = frozen_range.as_ref() {
                        formal_review
                            && crate::work_unit_service::range_review::range_review_ready(
                                &self.db, frozen,
                            )
                            .await?
                            && (!matches!(unit.assigned_actor, Some(db::ActorRef::Agent(_)))
                                || WorkspaceRepo::get_group_by_work_unit_id(&*self.db, &unit.id)
                                    .await?
                                    .is_some())
                    } else if has_review_subject || formal_review {
                        if !has_review_subject || !formal_review {
                            false
                        } else {
                            crate::task_rework::review_subject_ready(&self.db, &unit.id).await?
                        }
                    } else {
                        true
                    };
                    let review_barrier_message = review_barrier_messages.get(&unit.id).cloned();
                    let (state, reason, blocker) = match () {
                () if !active_execution_ids.is_empty() => {
                    ("running", Some("an Execution is active"), None)
                }
                () if !review_subject_ready => (
                    "waiting_dependency",
                    Some(if frozen_range.is_some() {
                        "the range review checkpoint or its read-only checkout is not ready"
                    } else {
                        "the exact reviewed WorkUnit result is not ready"
                    }),
                    None,
                ),
                () if awaiting_acceptance => (
                    "awaiting_acceptance",
                    Some("a completed Execution result awaits WorkUnit acceptance"),
                    None,
                ),
                () if awaiting_review_approval => (
                    "awaiting_review_approval",
                    Some("the latest exact review line does not have a current satisfied Gate evaluation"),
                    None,
                ),
                () if recovery_required_work_units.contains(&unit.id) => (
                    "awaiting_recovery",
                    Some("an exact interrupted attempt must be resumed or resolved before fresh work"),
                    None,
                ),
                () if unit.assigned_actor.is_none() => (
                    "unassigned",
                    Some("WorkUnit has no exact assigned Actor"),
                    Some((
                        "work_unit_unassigned",
                        "WorkUnit has no exact assigned Actor; allocation is required",
                    )),
                ),
                ()
                    if matches!(unit.assigned_actor, Some(db::ActorRef::Human(_))) =>
                {
                    (
                        "waiting_human",
                        Some("assigned to a Human; no harness Execution will be created"),
                        None,
                    )
                }
                () if agent_unavailable => (
                    "blocked",
                    Some("assigned Agent is missing or paused"),
                    Some(("agent_unavailable", "assigned Agent is missing or paused")),
                ),
                () if !allocation_eligible => (
                    "blocked",
                    Some("assigned Actor has no active TaskRole membership"),
                    Some((
                        "membership_inactive",
                        "assigned Actor has no active TaskRole membership",
                    )),
                ),
                () if !unsatisfied_dependency_ids.is_empty() => (
                    "waiting_dependency",
                    Some("one or more prerequisites are unsatisfied"),
                    None,
                ),
                () if review_barrier_message.is_some() => (
                    "awaiting_review_checkpoint",
                    review_barrier_message.as_deref(),
                    None,
                ),
                () if correction_barrier.is_some() => {
                    let reason = if correction_barrier
                        .as_ref()
                        .is_some_and(|barrier| barrier.reason == "stale_integrated_base")
                    {
                        "the correction Workspace base is behind the exact current integrated head"
                    } else {
                        "an earlier same-repository correction is still pending integration"
                    };
                    ("waiting_dependency", Some(reason), None)
                }
                () if executor_wait.is_some() => (
                    "waiting_dependency",
                    executor_wait.as_deref(),
                    None,
                ),
                () if !result_available => (
                    "blocked",
                    Some("exact consumed result is not available"),
                    Some((
                        "result_unavailable",
                        "WorkUnit requires an exact completed source result",
                    )),
                ),
                () if !workspace_ready => (
                    "blocked",
                    Some("repository Workspace is not prepared"),
                    Some((
                        "workspace_not_prepared",
                        "repository WorkUnit Workspace must be prepared before launch",
                    )),
                ),
                () => ("ready", None, None),
            };
                    (
                        state,
                        reason.map(str::to_owned),
                        blocker,
                        allocation_eligible,
                    )
                }
            };
            if let Some((code, message)) = blocker {
                fatal = true;
                blockers.push(api_types::TaskLaunchBlockerResponse {
                    code: code.to_owned(),
                    message: message.to_owned(),
                    work_unit_id: Some(unit.id.clone()),
                });
            }
            // The dispatcher reevaluates dependencies. Do not pause other repositories,
            // interrupt an execution, or turn a temporary wait into a Task-wide failure.
            let (state, reason) =
                if state == "ready" && unit.requires_integration && !missing.is_empty() {
                    let selected = WorkUnitRepo::list_repository_ids(&*self.db, &unit.id).await?;
                    if let Some(issue) = missing
                        .iter()
                        .find(|m| selected.is_empty() || selected.contains(&m.repo_id))
                    {
                        ("waiting_dependency", Some(issue.message.clone()))
                    } else {
                        (state, reason)
                    }
                } else {
                    (state, reason)
                };
            units.push(api_types::WorkUnitDispatchResponse {
                work_unit_id: unit.id.clone(),
                title: unit.title,
                status: match unit.status {
                    WorkUnitStatus::Open => api_types::WorkUnitStatus::Open,
                    WorkUnitStatus::Completed => api_types::WorkUnitStatus::Completed,
                    WorkUnitStatus::Cancelled => api_types::WorkUnitStatus::Cancelled,
                },
                role: unit.role,
                assigned_actor: unit.assigned_actor.map(|actor| match actor {
                    db::ActorRef::Human(id) => api_types::ActorRef::Human(id),
                    db::ActorRef::Agent(id) => api_types::ActorRef::Agent(id),
                }),
                readiness: api_types::WorkUnitReadinessResponse {
                    runnable: state == "ready",
                    ready_for_allocation: state == "unassigned"
                        || state == "blocked" && !allocation_eligible,
                    active_execution_ids,
                    unsatisfied_dependency_ids,
                    awaiting_integration: state == "awaiting_integration",
                    awaiting_acceptance: state == "awaiting_acceptance",
                    awaiting_review_approval,
                },
                state: state.to_owned(),
                reason,
            });
        }

        let terminal = matches!(
            lifecycle.state,
            TaskLifecycleState::Done | TaskLifecycleState::Cancelled
        );
        let task_blocked = lifecycle.state == TaskLifecycleState::Blocked;
        if task_blocked {
            fatal = true;
            blockers.push(api_types::TaskLaunchBlockerResponse {
                code: "task_blocked".to_owned(),
                message: "TaskLifecycle is blocked; resolve the exact block before launch"
                    .to_owned(),
                work_unit_id: None,
            });
        }
        if terminal {
            blockers.push(api_types::TaskLaunchBlockerResponse {
                code: "task_terminal".to_owned(),
                message: "terminal Task cannot be launched".to_owned(),
                work_unit_id: None,
            });
        }
        let can_launch = !fatal
            && !terminal
            && matches!(
                dispatch.state,
                TaskDispatchState::Idle | TaskDispatchState::Running
            )
            && matches!(
                lifecycle.state,
                TaskLifecycleState::Backlog
                    | TaskLifecycleState::Ready
                    | TaskLifecycleState::Active
                    | TaskLifecycleState::Blocked
            );
        Ok(api_types::TaskLaunchPreflightResponse {
            task_id: task.id,
            task_version: task.version,
            lifecycle: task_lifecycle_response(&lifecycle),
            dispatch: task_dispatch_response(&dispatch),
            can_launch,
            can_pause: dispatch.state == TaskDispatchState::Running,
            can_resume: dispatch.state == TaskDispatchState::Paused && !terminal,
            can_cancel: !matches!(
                lifecycle.state,
                TaskLifecycleState::Done
                    | TaskLifecycleState::Cancelled
                    | TaskLifecycleState::Merging
            ),
            blockers,
            work_units: units,
        })
    }

    /// Record the durable intent to dispatch this Task. Preflight is checked
    /// before the write; an exact idempotent replay returns its original
    /// receipt without re-evaluating newer execution facts.
    pub async fn launch_task(
        &self,
        task_id: &str,
        expected_task_version: i64,
        expected_lifecycle_version: i64,
        requested_by: &api_types::ActorRef,
        idempotency_key: &str,
    ) -> Result<TaskDispatchWrite> {
        self.apply_dispatch_operation(
            task_id,
            TaskDispatchOperation::Launch,
            TaskDispatchState::Running,
            expected_task_version,
            expected_lifecycle_version,
            requested_by,
            None,
            idempotency_key,
            |preflight| preflight.can_launch,
            "Task launch is not available for the current WorkUnits",
        )
        .await
    }

    pub async fn pause_task(
        &self,
        task_id: &str,
        expected_task_version: i64,
        expected_lifecycle_version: i64,
        requested_by: &api_types::ActorRef,
        reason: Option<String>,
        idempotency_key: &str,
    ) -> Result<TaskDispatchWrite> {
        self.apply_dispatch_operation(
            task_id,
            TaskDispatchOperation::Pause,
            TaskDispatchState::Paused,
            expected_task_version,
            expected_lifecycle_version,
            requested_by,
            reason,
            idempotency_key,
            |preflight| preflight.can_pause,
            "Task is not running; pause is not available",
        )
        .await
    }

    pub async fn resume_task(
        &self,
        task_id: &str,
        expected_task_version: i64,
        expected_lifecycle_version: i64,
        requested_by: &api_types::ActorRef,
        idempotency_key: &str,
    ) -> Result<TaskDispatchWrite> {
        self.apply_dispatch_operation(
            task_id,
            TaskDispatchOperation::Resume,
            TaskDispatchState::Running,
            expected_task_version,
            expected_lifecycle_version,
            requested_by,
            None,
            idempotency_key,
            |preflight| preflight.can_resume,
            "Task is not paused; resume is not available",
        )
        .await
    }

    pub async fn record_cancelled_dispatch(
        &self,
        task_id: &str,
        expected_task_version: i64,
        expected_lifecycle_version: i64,
        requested_by: &api_types::ActorRef,
        reason: Option<String>,
        idempotency_key: &str,
    ) -> Result<TaskDispatchWrite> {
        self.apply_dispatch_operation(
            task_id,
            TaskDispatchOperation::Cancel,
            TaskDispatchState::Cancelled,
            expected_task_version,
            expected_lifecycle_version,
            requested_by,
            reason,
            idempotency_key,
            |preflight| preflight.can_cancel,
            "Task cannot be cancelled in its current lifecycle",
        )
        .await
    }

    /// Record the cancellation request after the lifecycle transition has
    /// already made the Task terminal. This keeps the dispatch receipt while
    /// allowing the caller's expected versions to bind the original request.
    pub async fn record_cancelled_dispatch_after_cancel(
        &self,
        task_id: &str,
        expected_task_version: i64,
        expected_lifecycle_version: i64,
        requested_by: &api_types::ActorRef,
        reason: Option<String>,
        idempotency_key: &str,
    ) -> Result<TaskDispatchWrite> {
        if idempotency_key.trim().is_empty() || idempotency_key.len() > 256 {
            return Err(ServiceError::invalid_operation(
                "Task dispatch idempotency_key must contain 1 to 256 characters",
            ));
        }
        TaskRepo::get_by_id(&*self.db, task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", task_id.to_owned()))?;
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*self.db, task_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("task lifecycle", task_id.to_owned()))?;
        if lifecycle.state != TaskLifecycleState::Cancelled {
            return Err(ServiceError::invalid_operation(
                "Task dispatch cancellation receipt requires a cancelled TaskLifecycle",
            ));
        }
        let (kind, id) = match requested_by {
            api_types::ActorRef::Human(id) => ("human", Some(id.clone())),
            api_types::ActorRef::Agent(id) => ("agent", Some(id.clone())),
        };
        let request_digest = task_dispatch_request_digest(
            task_id,
            TaskDispatchOperation::Cancel,
            TaskDispatchState::Cancelled,
            expected_task_version,
            expected_lifecycle_version,
            kind,
            id.as_deref().unwrap_or_default(),
            reason.as_deref().unwrap_or_default(),
        );
        if let Some(receipt) =
            TaskLifecycleRepo::get_task_dispatch_receipt(&*self.db, task_id, idempotency_key)
                .await?
        {
            if receipt.operation != TaskDispatchOperation::Cancel
                || receipt.request_digest != request_digest
            {
                return Err(db::DbError::IdempotencyConflict.into());
            }
            let dispatch = self.get_dispatch(task_id).await?;
            return Ok(TaskDispatchWrite {
                dispatch,
                receipt,
                replayed: true,
            });
        }
        Ok(TaskLifecycleRepo::transition_task_dispatch(
            &*self.db,
            TransitionTaskDispatch {
                task_id: task_id.to_owned(),
                operation: TaskDispatchOperation::Cancel,
                state: TaskDispatchState::Cancelled,
                expected_intent_version: self.get_dispatch(task_id).await?.version,
                requested_by_kind: kind.to_owned(),
                requested_by_id: id,
                reason,
                idempotency_key: idempotency_key.to_owned(),
                request_digest,
                receipt_id: new_uuid_v4(),
                created_at: now_rfc3339(),
            },
        )
        .await?)
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_dispatch_operation(
        &self,
        task_id: &str,
        operation: TaskDispatchOperation,
        state: TaskDispatchState,
        expected_task_version: i64,
        expected_lifecycle_version: i64,
        requested_by: &api_types::ActorRef,
        reason: Option<String>,
        idempotency_key: &str,
        allowed: impl Fn(&api_types::TaskLaunchPreflightResponse) -> bool,
        unavailable: &str,
    ) -> Result<TaskDispatchWrite> {
        if idempotency_key.trim().is_empty() || idempotency_key.len() > 256 {
            return Err(ServiceError::invalid_operation(
                "Task dispatch idempotency_key must contain 1 to 256 characters",
            ));
        }
        let (kind, id) = match requested_by {
            api_types::ActorRef::Human(id) => ("human", Some(id.clone())),
            api_types::ActorRef::Agent(id) => ("agent", Some(id.clone())),
        };
        let request_digest = task_dispatch_request_digest(
            task_id,
            operation,
            state,
            expected_task_version,
            expected_lifecycle_version,
            kind,
            id.as_deref().unwrap_or_default(),
            reason.as_deref().unwrap_or_default(),
        );
        if let Some(receipt) =
            TaskLifecycleRepo::get_task_dispatch_receipt(&*self.db, task_id, idempotency_key)
                .await?
        {
            if receipt.operation != operation || receipt.request_digest != request_digest {
                return Err(db::DbError::IdempotencyConflict.into());
            }
        } else {
            let task = TaskRepo::get_by_id(&*self.db, task_id, false)
                .await?
                .ok_or_else(|| ServiceError::not_found("task", task_id.to_owned()))?;
            let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*self.db, task_id)
                .await?
                .ok_or_else(|| ServiceError::not_found("task lifecycle", task_id.to_owned()))?;
            if task.version != expected_task_version {
                return Err(db::DbError::TaskVersionConflict {
                    expected: expected_task_version,
                    actual: task.version,
                }
                .into());
            }
            if lifecycle.version != expected_lifecycle_version {
                return Err(db::DbError::VersionConflict.into());
            }
            let preflight = self.launch_preflight(task_id).await?;
            if !allowed(&preflight) {
                return Err(ServiceError::conflict(unavailable.to_owned()));
            }
        }
        Ok(TaskLifecycleRepo::transition_task_dispatch(
            &*self.db,
            TransitionTaskDispatch {
                task_id: task_id.to_owned(),
                operation,
                state,
                expected_intent_version: self.get_dispatch(task_id).await?.version,
                requested_by_kind: kind.to_owned(),
                requested_by_id: id,
                reason,
                idempotency_key: idempotency_key.to_owned(),
                request_digest,
                receipt_id: new_uuid_v4(),
                created_at: now_rfc3339(),
            },
        )
        .await?)
    }

    /// Build the exact PR9 lifecycle receipts required by a WorkUnit Execution
    /// admission. The caller commits these through WorkUnitExecutionRepo in
    /// the same transaction as the Execution and its authority records.
    pub(crate) async fn plan_execution_activation(
        &self,
        task: &Task,
        lifecycle: &db::TaskLifecycle,
    ) -> Result<Vec<db::TransitionTaskLifecycle>> {
        if lifecycle.task_id != task.id {
            return Err(ServiceError::invalid_operation(
                "TaskLifecycle activation plan belongs to another Task",
            ));
        }
        if crate::task_failure_retry::TaskFailureRetryService::has_exhausted_retry_budget(
            &self.db, &task.id,
        )
        .await?
        {
            return Err(ServiceError::invalid_operation(
                "Task retry budget is exhausted; runnable lifecycle states are fenced",
            ));
        }

        let edges = match lifecycle.state {
            TaskLifecycleState::Backlog => {
                let ready_version = lifecycle.version.checked_add(1).ok_or_else(|| {
                    ServiceError::invalid_operation("TaskLifecycle version cannot be incremented")
                })?;
                vec![
                    (
                        TaskLifecycleState::Ready,
                        format!("task:{}:backlog-to-ready", task.id),
                        format!("execution-start:{}:backlog:{}", task.id, lifecycle.version),
                    ),
                    (
                        TaskLifecycleState::Active,
                        format!("task:{}:active", task.id),
                        format!("execution-start:{}:active:{}", task.id, ready_version),
                    ),
                ]
            }
            TaskLifecycleState::Ready | TaskLifecycleState::Blocked => vec![(
                TaskLifecycleState::Active,
                format!("task:{}:active", task.id),
                format!("execution-start:{}:active:{}", task.id, lifecycle.version),
            )],
            TaskLifecycleState::Active => return Ok(Vec::new()),
            state => {
                return Err(ServiceError::invalid_operation(format!(
                    "cannot launch an Execution for Task lifecycle {state}"
                )));
            }
        };

        let mut planned = Vec::with_capacity(edges.len());
        let mut state = lifecycle.state;
        let mut lifecycle_version = lifecycle.version;
        let mut task_version = task.version;
        for (to_state, reason_ref, idempotency_key) in edges {
            if !allowed_transition(state, to_state) {
                return Err(ServiceError::Db(db::DbError::InvalidTransition));
            }
            let transition = build_lifecycle_transition_record(
                &task.id,
                task_version,
                lifecycle_version,
                state,
                to_state,
                lifecycle_cause(LifecycleCause::System(api_types::SystemComponent::Executor)),
                Some("execution_start".to_owned()),
                Some(reason_ref),
                idempotency_key,
            );
            task_version = task_version.checked_add(1).ok_or_else(|| {
                ServiceError::invalid_operation("Task version cannot be incremented")
            })?;
            lifecycle_version = lifecycle_version.checked_add(1).ok_or_else(|| {
                ServiceError::invalid_operation("TaskLifecycle version cannot be incremented")
            })?;
            state = to_state;
            planned.push(transition);
        }
        Ok(planned)
    }

    pub async fn block(
        &self,
        task_id: &str,
        cause: LifecycleCause,
        reason_kind: impl Into<String>,
        reason_ref: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<TaskLifecycleTransitionResult> {
        let task = TaskRepo::get_by_id(&*self.db, task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", task_id.to_owned()))?;
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*self.db, task_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("task lifecycle", task_id.to_owned()))?;
        if matches!(
            lifecycle.state,
            TaskLifecycleState::Blocked | TaskLifecycleState::Done | TaskLifecycleState::Cancelled
        ) {
            return Ok(TaskLifecycleTransitionResult {
                task,
                lifecycle,
                transition: None,
            });
        }
        self.transition(TransitionLifecycleInput {
            task_id: task.id,
            expected_task_version: task.version,
            to_state: TaskLifecycleState::Blocked,
            cause,
            reason_kind: Some(reason_kind.into()),
            reason_ref: Some(reason_ref.into()),
            idempotency_key: idempotency_key.into(),
        })
        .await
    }

    pub async fn transition(
        &self,
        input: TransitionLifecycleInput,
    ) -> Result<TaskLifecycleTransitionResult> {
        self.transition_inner(input, None).await
    }

    /// Apply an externally requested transition against the exact public
    /// TaskLifecycle version. The Task row still has its own transactional
    /// version check, but clients do not use it as lifecycle authority.
    pub async fn transition_at_lifecycle_version(
        &self,
        input: TransitionLifecycleInput,
        expected_lifecycle_version: i64,
    ) -> Result<TaskLifecycleTransitionResult> {
        self.transition_inner(input, Some(expected_lifecycle_version))
            .await
    }

    /// Resolve [`LifecycleCause::PrFeedbackRework`] into the exact durable
    /// cause of its edge. Every other cause is returned unchanged.
    async fn resolve_pr_feedback_rework(
        &self,
        mut input: TransitionLifecycleInput,
    ) -> Result<TransitionLifecycleInput> {
        let LifecycleCause::PrFeedbackRework { supersession_id } = &input.cause else {
            return Ok(input);
        };
        let supersession = PrReworkRepo::get_supersession(&*self.db, supersession_id)
            .await?
            .filter(|supersession| supersession.task_id == input.task_id)
            .ok_or_else(|| {
                ServiceError::invalid_operation(
                    "pr_feedback_rework requires its exact supersession of this Task",
                )
            })?;
        if input.reason_kind.as_deref() != Some(db::PR_FEEDBACK_REWORK_REASON_KIND)
            || input.reason_ref.as_deref() != Some(supersession.id.as_str())
        {
            return Err(ServiceError::invalid_operation(
                "pr_feedback_rework must name its supersession as the reason",
            ));
        }
        input.cause = match input.to_state {
            TaskLifecycleState::Blocked => {
                LifecycleCause::MergeOperation(supersession.task_merge_operation_id.clone())
            }
            TaskLifecycleState::Active => {
                LifecycleCause::DomainEvent(supersession.result_event_id.clone())
            }
            _ => {
                return Err(ServiceError::invalid_operation(
                    "pr_feedback_rework admits only Merging -> Blocked and Blocked -> Active",
                ));
            }
        };
        Ok(input)
    }

    async fn transition_inner(
        &self,
        input: TransitionLifecycleInput,
        expected_lifecycle_version: Option<i64>,
    ) -> Result<TaskLifecycleTransitionResult> {
        let input = self.resolve_pr_feedback_rework(input).await?;
        match (&input.reason_kind, &input.reason_ref) {
            (None, None) => {}
            (Some(kind), Some(reference))
                if !kind.trim().is_empty() && !reference.trim().is_empty() => {}
            _ => {
                return Err(ServiceError::Domain(
                    "reason_kind and reason_ref must be supplied together and be non-empty"
                        .to_owned(),
                ));
            }
        }
        self.validate_cause(&input.task_id, &input.cause).await?;
        let cause = lifecycle_cause(input.cause);
        // Resolve the durable receipt first. This lets a retry after a crash
        // return the original GateEvaluation reference even if the aggregate
        // has advanced since the transition committed.
        let replay = TaskLifecycleRepo::get_task_lifecycle_transition(
            &*self.db,
            db::TaskLifecycleTransitionIdentity {
                task_id: input.task_id.clone(),
                idempotency_key: input.idempotency_key.clone(),
                expected_task_version: expected_lifecycle_version
                    .is_none()
                    .then_some(input.expected_task_version),
                expected_lifecycle_version,
                to_state: input.to_state,
                cause_kind: cause.kind.clone(),
                cause_ref: cause.cause_ref.clone(),
                reason_kind: input.reason_kind.clone(),
                reason_ref: input.reason_ref.clone(),
                gate_evaluation_id: cause.gate_evaluation_id.clone(),
            },
        )
        .await?;
        let task = TaskRepo::get_by_id(&*self.db, &input.task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", input.task_id.clone()))?;
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*self.db, &input.task_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("task lifecycle", input.task_id.clone()))?;
        if let Some(transition) = replay {
            return Ok(TaskLifecycleTransitionResult {
                task,
                lifecycle,
                transition: Some(transition),
            });
        }
        if expected_lifecycle_version.is_some_and(|expected| lifecycle.version != expected) {
            return Err(ServiceError::Db(db::DbError::VersionConflict));
        }
        if matches!(
            input.to_state,
            TaskLifecycleState::Ready | TaskLifecycleState::Active
        ) && crate::task_failure_retry::TaskFailureRetryService::has_exhausted_retry_budget(
            &self.db,
            &input.task_id,
        )
        .await?
        {
            return Err(ServiceError::invalid_operation(
                "Task retry budget is exhausted; runnable lifecycle states are fenced",
            ));
        }
        if task.version != input.expected_task_version {
            return Err(ServiceError::Db(db::DbError::TaskVersionConflict {
                expected: input.expected_task_version,
                actual: task.version,
            }));
        }
        if !allowed_transition(lifecycle.state, input.to_state) {
            return Err(ServiceError::Db(db::DbError::InvalidTransition));
        }
        if lifecycle.state == TaskLifecycleState::Blocked
            && matches!(
                input.to_state,
                TaskLifecycleState::Ready | TaskLifecycleState::Active
            )
            && (task.error_annotation.is_some()
                || task.blocked_json.is_some()
                || task.failed_json.is_some())
        {
            return Err(ServiceError::invalid_operation(
                "a Task with pending blocking metadata can leave Blocked only through exact Execution admission or cancellation",
            ));
        }
        if lifecycle.state == TaskLifecycleState::ReadyToMerge
            && input.to_state == TaskLifecycleState::Active
            && cause.kind != "gate_evaluation"
        {
            let exact_retry_rework = if cause.kind == "domain_event" {
                match cause.cause_ref.as_deref() {
                    Some(event_id) => {
                        if let Some(event) = DomainEventRepo::get_event(&*self.db, event_id).await?
                        {
                            let failure_ref =
                                serde_json::from_str::<serde_json::Value>(&event.payload_json)
                                    .ok()
                                    .and_then(|payload| {
                                        payload
                                            .get("failure_ref")
                                            .and_then(serde_json::Value::as_str)
                                            .map(str::to_owned)
                                    });
                            failure_ref.as_deref() == input.reason_ref.as_deref()
                                && crate::task_failure_retry::TaskFailureRetryService::is_rework_request_event(
                                    &self.db, &event,
                                )
                                .await?
                        } else {
                            false
                        }
                    }
                    None => false,
                }
            } else {
                false
            };
            if !exact_retry_rework {
                return Err(ServiceError::invalid_operation(
                    "ready_to_merge can return to active only from a new exact GateEvaluation or exact retry receipt",
                ));
            }
        }
        if input.to_state == TaskLifecycleState::Merging {
            return Err(ServiceError::invalid_operation(
                "merging is admitted only by an atomic TaskMerge integration operation",
            ));
        }
        if let Some(evaluation_id) = cause.gate_evaluation_id.as_deref() {
            self.validate_gate_lifecycle_cause(
                &task.id,
                lifecycle.state,
                input.to_state,
                lifecycle.reason_ref.as_deref(),
                input.reason_ref.as_deref(),
                evaluation_id,
            )
            .await?;
        }
        if lifecycle.state == input.to_state {
            return Ok(TaskLifecycleTransitionResult {
                task,
                lifecycle,
                transition: None,
            });
        }
        if input.to_state == TaskLifecycleState::Done && cause.kind != "merge_operation" {
            return Err(ServiceError::invalid_operation(
                "done requires the exact successful TaskMerge operation",
            ));
        }
        if lifecycle.state == TaskLifecycleState::Merging
            && input.to_state == TaskLifecycleState::Blocked
            && cause.kind != "merge_operation"
        {
            return Err(ServiceError::invalid_operation(
                "failed merge lifecycle transition requires its exact TaskMerge operation",
            ));
        }

        let transition = build_lifecycle_transition_record(
            &task.id,
            input.expected_task_version,
            lifecycle.version,
            lifecycle.state,
            input.to_state,
            cause,
            input.reason_kind,
            input.reason_ref,
            input.idempotency_key,
        );
        let write = TaskLifecycleRepo::transition_task_lifecycle(&*self.db, transition).await?;
        if let Some(event) = write.event.as_ref() {
            DomainEventService::publish_committed_hint(&self.event_bus, event);
        }
        let updated_task = TaskRepo::get_by_id(&*self.db, &task.id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", task.id.clone()))?;
        Ok(TaskLifecycleTransitionResult {
            task: updated_task,
            lifecycle: write.lifecycle.clone(),
            transition: Some(write),
        })
    }

    async fn validate_gate_lifecycle_cause(
        &self,
        task_id: &str,
        from_state: TaskLifecycleState,
        to_state: TaskLifecycleState,
        current_reason_ref: Option<&str>,
        reason_ref: Option<&str>,
        evaluation_id: &str,
    ) -> Result<()> {
        let evaluation = GateRepo::get_gate_evaluation(&*self.db, evaluation_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("GateEvaluation", evaluation_id.to_owned()))?;
        let gate = GateRepo::get_gate(&*self.db, &evaluation.gate_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("Gate", evaluation.gate_id.clone()))?;
        let is_merge_readiness = evaluation.task_id == task_id
            && gate.task_id == task_id
            && gate.gate_kind == "merge_readiness"
            && gate.scope_kind == db::GateScopeKind::Task
            && gate.scope_id == task_id
            && gate.active_policy_revision == Some(evaluation.policy_revision);
        let is_supported_edge = match (from_state, to_state) {
            (TaskLifecycleState::Active, TaskLifecycleState::ReadyToMerge) => {
                evaluation.outcome == GateEvaluationOutcome::Satisfied
                    && reason_ref == Some(evaluation_id)
            }
            (TaskLifecycleState::ReadyToMerge, TaskLifecycleState::Active) => {
                current_reason_ref != Some(evaluation_id) && reason_ref == Some(evaluation_id)
            }
            _ => false,
        };
        if !is_merge_readiness
            || !is_supported_edge
            || !GateRepo::is_latest_gate_evaluation(
                &*self.db,
                &gate.id,
                evaluation.policy_revision,
                evaluation_id,
            )
            .await?
            || !GateRepo::gate_evaluation_inputs_are_current(&*self.db, evaluation_id).await?
        {
            return Err(ServiceError::invalid_operation(
                "GateEvaluation is stale or does not authorize this exact merge lifecycle edge",
            ));
        }
        if from_state == TaskLifecycleState::Active
            && to_state == TaskLifecycleState::ReadyToMerge
            && evaluation.outcome == GateEvaluationOutcome::Satisfied
            && reason_ref == Some(evaluation_id)
        {
            self.validate_repository_batch_ready(task_id, evaluation_id)
                .await?;
        }
        Ok(())
    }

    async fn validate_repository_batch_ready(
        &self,
        task_id: &str,
        evaluation_id: &str,
    ) -> Result<()> {
        let has_repository_set_revision: i64 = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM sqlite_master
                 WHERE type = 'table' AND name = 'task_repository_set_revision'
             )",
        )
        .fetch_one(self.db.pool())
        .await?;
        if has_repository_set_revision == 0 {
            // Before V183, a Task had one repository on task.repo_id and
            // ReadyToMerge did not require a repository merge batch.
            return Ok(());
        }
        let repository_set = TaskRepositorySetRepo::get_current(&*self.db, task_id)
            .await?
            .ok_or_else(|| {
                ServiceError::invalid_operation(
                    "merge readiness requires a current Task repository set",
                )
            })?;
        let writable_repository_count = repository_set
            .repositories
            .iter()
            .filter(|repository| {
                matches!(
                    repository.role,
                    db::TaskRepositoryRole::Primary | db::TaskRepositoryRole::Affected
                )
            })
            .count();
        let batches = TaskRepositoryMergeBatchRepo::list_by_task(&*self.db, task_id).await?;
        let mut matching = batches
            .iter()
            .filter(|batch| batch.gate_evaluation_id == evaluation_id);
        let Some(batch) = matching.next() else {
            if writable_repository_count == 1 {
                // Preserve the 0.9.1 single-repository path. Multi-repository
                // Tasks need their exact candidate batch before readiness.
                return Ok(());
            }
            return Err(ServiceError::invalid_operation(
                "multi-repository merge batch must be prepared before ReadyToMerge",
            ));
        };
        if matching.next().is_some() {
            return Err(ServiceError::invalid_operation(
                "GateEvaluation has more than one repository merge batch",
            ));
        }
        if batch.repository_set_revision != repository_set.revision
            || !matches!(
                batch.state,
                db::TaskRepositoryMergeBatchState::Open
                    | db::TaskRepositoryMergeBatchState::Completed
            )
        {
            return Err(ServiceError::invalid_operation(
                "repository merge batch is stale or not ready",
            ));
        }
        let rows = TaskRepositoryMergeBatchRepo::list_repositories(&*self.db, &batch.id).await?;
        if rows.is_empty() {
            return Err(ServiceError::invalid_operation(
                "repository merge batch has no changed repository rows",
            ));
        }
        let task = TaskRepo::get_by_id(&*self.db, task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", task_id.to_owned()))?;
        for row in &rows {
            let repository_is_writable = repository_set.repositories.iter().any(|repository| {
                repository.revision == batch.repository_set_revision
                    && repository.repo_id == row.repo_id
                    && matches!(
                        repository.role,
                        db::TaskRepositoryRole::Primary | db::TaskRepositoryRole::Affected
                    )
            });
            if !repository_is_writable
                || row.repository_set_revision != batch.repository_set_revision
            {
                return Err(ServiceError::invalid_operation(
                    "repository merge batch contains a repository outside its exact writable set",
                ));
            }
            let repo = RepoRepo::get_by_id(&*self.db, &row.repo_id)
                .await?
                .filter(|repo| repo.project_id == task.project_id)
                .ok_or_else(|| ServiceError::not_found("repo", row.repo_id.clone()))?;
            let metadata = if repo.work_mode == db::WorkMode::PullRequest {
                PrMetadataRepo::get_by_task_repo(&*self.db, task_id, &row.repo_id).await?
            } else {
                None
            };
            if !repository_merge_row_ready(task_id, row, &repo, metadata.as_ref()) {
                return Err(ServiceError::invalid_operation(format!(
                    "repository merge batch is not ready for repository {}",
                    row.repo_id
                )));
            }
        }
        Ok(())
    }

    async fn validate_cause(&self, task_id: &str, cause: &LifecycleCause) -> Result<()> {
        let matches_task = match cause {
            LifecycleCause::Actor(_) | LifecycleCause::System(_) => return Ok(()),
            LifecycleCause::GateEvaluation(id) => GateRepo::get_gate_evaluation(&*self.db, id)
                .await?
                .is_some_and(|evaluation| evaluation.task_id == task_id),
            LifecycleCause::Execution(id) => ExecutionRepo::get_by_id(&*self.db, id)
                .await?
                .is_some_and(|execution| execution.task_id == task_id),
            LifecycleCause::ValidationRun(id) => {
                ValidationRunRepo::get_validation_run(&*self.db, id)
                    .await?
                    .is_some_and(|run| run.task_id == task_id)
            }
            LifecycleCause::WorkUnit(id) => WorkUnitRepo::get_by_id(&*self.db, id)
                .await?
                .is_some_and(|unit| unit.task_id == task_id),
            LifecycleCause::MergeOperation(id) => {
                TaskIntegrationOperationRepo::get_by_id(&*self.db, id)
                    .await?
                    .is_some_and(|operation| operation.task_id == task_id)
            }
            LifecycleCause::DomainEvent(id) => DomainEventRepo::get_event(&*self.db, id)
                .await?
                .is_some_and(|event| event.scope_type == "task" && event.scope_id == task_id),
            // Resolved to its exact edge cause before validation.
            LifecycleCause::PrFeedbackRework { .. } => false,
        };
        if matches_task {
            Ok(())
        } else {
            Err(ServiceError::invalid_operation(
                "Task lifecycle cause is missing or belongs to another Task",
            ))
        }
    }
}

struct CauseFields {
    kind: String,
    cause_ref: Option<String>,
    gate_evaluation_id: Option<String>,
    actor_type: String,
    actor_id: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn build_lifecycle_transition_record(
    task_id: &str,
    expected_task_version: i64,
    expected_lifecycle_version: i64,
    expected_state: TaskLifecycleState,
    to_state: TaskLifecycleState,
    cause: CauseFields,
    reason_kind: Option<String>,
    reason_ref: Option<String>,
    idempotency_key: String,
) -> db::TransitionTaskLifecycle {
    let now = now_rfc3339();
    let event = CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "task.lifecycle_changed".to_owned(),
        entity_type: "task".to_owned(),
        entity_id: task_id.to_owned(),
        actor_type: cause.actor_type.clone(),
        actor_id: cause.actor_id.clone(),
        scope_type: "task".to_owned(),
        scope_id: task_id.to_owned(),
        correlation_id: idempotency_key.clone(),
        causation_id: cause.cause_ref.clone(),
        causation_depth: 1,
        dedupe_key: Some(format!("task-lifecycle:{task_id}:{idempotency_key}")),
        payload_json: json!({
            "task_id": task_id,
            "from_state": expected_state,
            "to_state": to_state,
            "from_version": expected_lifecycle_version,
            "to_version": expected_lifecycle_version + 1,
            "cause_kind": cause.kind,
            "cause_ref": cause.cause_ref,
            "gate_evaluation_id": cause.gate_evaluation_id,
            "reason_kind": reason_kind,
            "reason_ref": reason_ref,
        })
        .to_string(),
        created_at: now.clone(),
    };
    db::TransitionTaskLifecycle {
        id: new_uuid_v4(),
        task_id: task_id.to_owned(),
        expected_task_version,
        expected_lifecycle_version,
        expected_state,
        to_state,
        cause_kind: cause.kind,
        cause_ref: cause.cause_ref,
        reason_kind,
        reason_ref,
        gate_evaluation_id: cause.gate_evaluation_id,
        idempotency_key,
        updated_at: now,
        event,
    }
}

fn lifecycle_cause(cause: LifecycleCause) -> CauseFields {
    match cause {
        LifecycleCause::Actor(actor) => match actor {
            Actor::User { user_id, source } => CauseFields {
                kind: "actor".to_owned(),
                cause_ref: Some(format!(
                    "user:{}:source:{source}",
                    user_id.as_deref().unwrap_or("unknown")
                )),
                gate_evaluation_id: None,
                actor_type: "human".to_owned(),
                actor_id: user_id,
            },
            Actor::Agent {
                agent_id,
                execution_id,
            } => CauseFields {
                kind: "actor".to_owned(),
                cause_ref: Some(format!(
                    "agent:{agent_id}:execution:{}",
                    execution_id.as_deref().unwrap_or("none")
                )),
                gate_evaluation_id: None,
                actor_type: "agent".to_owned(),
                actor_id: Some(agent_id),
            },
            Actor::System { component } => CauseFields {
                kind: "actor".to_owned(),
                cause_ref: Some(format!("system:{component}")),
                gate_evaluation_id: None,
                actor_type: "system".to_owned(),
                actor_id: None,
            },
        },
        LifecycleCause::GateEvaluation(id) => CauseFields {
            kind: "gate_evaluation".to_owned(),
            cause_ref: Some(id.clone()),
            gate_evaluation_id: Some(id),
            actor_type: "system".to_owned(),
            actor_id: None,
        },
        LifecycleCause::Execution(id) => fact_cause("execution", id),
        LifecycleCause::ValidationRun(id) => fact_cause("validation_run", id),
        LifecycleCause::WorkUnit(id) => fact_cause("work_unit", id),
        LifecycleCause::MergeOperation(id) => fact_cause("merge_operation", id),
        LifecycleCause::DomainEvent(id) => fact_cause("domain_event", id),
        // Unreachable after `resolve_pr_feedback_rework`; the receipt trigger
        // rejects this cause if it ever reaches the database.
        LifecycleCause::PrFeedbackRework { supersession_id } => {
            fact_cause("pr_feedback_rework", supersession_id)
        }
        LifecycleCause::System(component) => CauseFields {
            kind: "system".to_owned(),
            cause_ref: Some(component.to_string()),
            gate_evaluation_id: None,
            actor_type: "system".to_owned(),
            actor_id: None,
        },
    }
}

fn fact_cause(kind: &str, id: String) -> CauseFields {
    CauseFields {
        kind: kind.to_owned(),
        cause_ref: Some(id),
        gate_evaluation_id: None,
        actor_type: "system".to_owned(),
        actor_id: None,
    }
}

fn repository_merge_row_ready(
    task_id: &str,
    row: &db::TaskRepositoryMergeBatchRepoRow,
    repo: &db::Repo,
    metadata: Option<&db::PrMetadata>,
) -> bool {
    if row.task_id != task_id
        || row.repo_id != repo.id
        || row.work_unit_repository_integration_id.is_none()
        || row.task_merge_operation_id.is_none()
        || row.before_sha.as_deref().is_none_or(str::is_empty)
        || row.after_sha.as_deref().is_none_or(str::is_empty)
    {
        return false;
    }
    match &repo.work_mode {
        db::WorkMode::PullRequest => {
            row.state == db::TaskRepositoryMergeBatchRepoState::Open
                && row.pr_metadata_id.as_deref().is_some_and(|metadata_id| {
                    metadata.is_some_and(|metadata| {
                        metadata.id == metadata_id
                            && metadata.task_id == row.task_id
                            && metadata.repo_id.as_deref() == Some(repo.id.as_str())
                            && metadata.pr_state.eq_ignore_ascii_case("open")
                            && metadata.admission_status == "open"
                            && metadata.task_merge_operation_id.as_deref()
                                == row.task_merge_operation_id.as_deref()
                            && metadata.publish_operation_id.is_some()
                    })
                })
        }
        db::WorkMode::DirectMerge => {
            row.state == db::TaskRepositoryMergeBatchRepoState::Integrated
                && row
                    .after_sha
                    .as_deref()
                    .is_some_and(|sha| !sha.trim().is_empty())
        }
    }
}

fn allowed_transition(from: TaskLifecycleState, to: TaskLifecycleState) -> bool {
    use TaskLifecycleState as S;
    matches!(
        (from, to),
        (S::Backlog, S::Ready | S::Cancelled)
            | (S::Backlog, S::Blocked)
            | (S::Ready, S::Active | S::Blocked | S::Cancelled)
            | (
                S::Active,
                S::Ready | S::Blocked | S::ReadyToMerge | S::Cancelled
            )
            | (S::Blocked, S::Ready | S::Active | S::Cancelled)
            | (
                S::ReadyToMerge,
                S::Active | S::Merging | S::Blocked | S::Cancelled
            )
            | (S::Merging, S::Done | S::Blocked)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate_engine::{
        GateEngine, GatePolicyDocument, GateScopeRequirement, ValidationRequirement,
    };
    use db::{
        CreateDomainEvent, CreateEvidence, CreateProject, CreateRepo, CreateTask,
        CreateTaskIntegrationOperation, CreateValidationRun, CreateWorkspace,
        FinishTaskIntegrationOperation, FinishValidationRun, GateScopeKind, ProjectRepo, RepoRepo,
        TaskIntegrationOperationKind, TaskIntegrationOperationRepo, TaskIntegrationOperationStatus,
        TaskLifecycleRepo, TaskRepositoryMergeBatch, TaskRepositoryMergeBatchRepo,
        TaskRepositoryMergeBatchRepoRow, TaskRepositoryMergeBatchRepoState,
        TaskRepositoryMergeBatchState, TaskRepositorySetRepo, ValidationRunRepo,
        ValidationRunStatus, WorkMode, WorkspaceRepo, WorkspaceStatus,
    };
    use serde_json::Value;
    use sha2::Digest;

    #[test]
    fn multirepo_lifecycle_all_repository_prs_required_for_ready_to_merge() {
        let now = now_rfc3339();
        let repo = |id: &str| db::Repo {
            id: id.to_owned(),
            project_id: "project".to_owned(),
            name: id.to_owned(),
            remote_url: "https://example.invalid/repo.git".to_owned(),
            local_path: None,
            work_mode: db::WorkMode::PullRequest,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        let row = |repo_id: &str, state| db::TaskRepositoryMergeBatchRepoRow {
            batch_id: "batch".to_owned(),
            task_id: "task".to_owned(),
            repository_set_revision: 1,
            repo_id: repo_id.to_owned(),
            position: 0,
            state,
            work_unit_repository_integration_id: Some(format!("integration-{repo_id}")),
            task_merge_operation_id: Some(format!("merge-{repo_id}")),
            pr_metadata_id: Some(format!("metadata-{repo_id}")),
            before_sha: Some("before".to_owned()),
            after_sha: Some("after".to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        let metadata = |repo_id: &str| db::PrMetadata {
            id: format!("metadata-{repo_id}"),
            task_id: "task".to_owned(),
            repo_id: Some(repo_id.to_owned()),
            provider_type: "github".to_owned(),
            provider_pr_id: Some(format!("pr-{repo_id}")),
            pr_url: Some(format!("https://example.invalid/{repo_id}/pull/1")),
            source_branch: "task/change".to_owned(),
            target_branch: "main".to_owned(),
            pr_state: "open".to_owned(),
            merge_status: "pending".to_owned(),
            admission_status: "open".to_owned(),
            task_merge_operation_id: Some(format!("merge-{repo_id}")),
            publish_operation_id: Some(format!("publish-{repo_id}")),
            last_synced_at: Some(now.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        let primary_repo = repo("primary");
        let affected_repo = repo("affected");
        let primary_row = row("primary", db::TaskRepositoryMergeBatchRepoState::Open);
        let affected_pending = row("affected", db::TaskRepositoryMergeBatchRepoState::Pending);
        let primary_metadata = metadata("primary");

        assert!(repository_merge_row_ready(
            "task",
            &primary_row,
            &primary_repo,
            Some(&primary_metadata)
        ));
        assert!(!repository_merge_row_ready(
            "task",
            &affected_pending,
            &affected_repo,
            None
        ));

        let affected_row = row("affected", db::TaskRepositoryMergeBatchRepoState::Open);
        let affected_metadata = metadata("affected");
        assert!(repository_merge_row_ready(
            "task",
            &affected_row,
            &affected_repo,
            Some(&affected_metadata)
        ));
        let mut unadmitted = affected_metadata;
        unadmitted.admission_status = "admitted".to_owned();
        assert!(!repository_merge_row_ready(
            "task",
            &affected_row,
            &affected_repo,
            Some(&unadmitted)
        ));
        let mut rebound = metadata("affected");
        rebound.task_merge_operation_id = Some("merge-other-repository".to_owned());
        assert!(!repository_merge_row_ready(
            "task",
            &affected_row,
            &affected_repo,
            Some(&rebound)
        ));
    }

    async fn seeded_task(
        lifecycle_state: TaskLifecycleState,
    ) -> (Arc<SqliteDb>, Arc<EventBus>, Task) {
        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool");
        db::run_migrations(&pool).await.expect("migrations");
        let db = Arc::new(SqliteDb::new(pool));
        let now = now_rfc3339();
        let project_id = new_uuid_v4();
        ProjectRepo::create(
            &*db,
            CreateProject {
                id: project_id.clone(),
                name: "PR9 Gate and lifecycle test".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Project");
        let repo_id = new_uuid_v4();
        RepoRepo::create(
            &*db,
            CreateRepo {
                id: repo_id.clone(),
                project_id: project_id.clone(),
                name: "test repo".to_owned(),
                remote_url: "https://example.invalid/forge.git".to_owned(),
                local_path: None,
                work_mode: WorkMode::DirectMerge,
                default_branch: "main".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Repo");
        let task = TaskRepo::create(
            &*db,
            CreateTask {
                repositories: Vec::new(),
                id: new_uuid_v4(),
                project_id,
                repo_id: Some(repo_id),
                parent_task_id: None,
                title: "Lifecycle target".to_owned(),
                description: None,
                lifecycle_state,
                is_automation: false,
                priority: 0,
                subtask_order: None,
                merge_config: None,
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("Task");
        (db, Arc::new(EventBus::new(16)), task)
    }

    async fn seeded_ready_task() -> (Arc<SqliteDb>, Arc<EventBus>, Task) {
        seeded_task(TaskLifecycleState::Ready).await
    }

    #[test]
    fn merge_states_require_gate_cause_and_normal_edges_are_finite() {
        assert!(allowed_transition(
            TaskLifecycleState::Active,
            TaskLifecycleState::ReadyToMerge
        ));
        assert!(allowed_transition(
            TaskLifecycleState::ReadyToMerge,
            TaskLifecycleState::Merging
        ));
        assert!(!allowed_transition(
            TaskLifecycleState::Active,
            TaskLifecycleState::Done
        ));
        assert!(!allowed_transition(
            TaskLifecycleState::Backlog,
            TaskLifecycleState::Merging
        ));
    }

    #[tokio::test]
    async fn block_records_aggregate_lifecycle_and_keeps_legacy_annotation_out_of_authority() {
        let (db, event_bus, task) = seeded_ready_task().await;
        let service = TaskLifecycleService::new(Arc::clone(&db), event_bus);
        let blocked = service
            .block(
                &task.id,
                LifecycleCause::System(SystemComponent::TaskDispatcher),
                "executor_unavailable",
                "execution:unavailable-1",
                "executor-unavailable:execution:unavailable-1",
            )
            .await
            .expect("block transition commits");
        assert_eq!(blocked.lifecycle.state, TaskLifecycleState::Blocked);
        assert_eq!(
            blocked.lifecycle.reason_kind.as_deref(),
            Some("executor_unavailable")
        );
        assert_eq!(
            blocked.lifecycle.reason_ref.as_deref(),
            Some("execution:unavailable-1")
        );
        assert!(blocked.transition.is_some());

        let replay = service
            .block(
                &task.id,
                LifecycleCause::System(SystemComponent::TaskDispatcher),
                "executor_unavailable",
                "execution:unavailable-1",
                "executor-unavailable:execution:unavailable-1",
            )
            .await
            .expect("repeated block is stable");
        assert_eq!(replay.lifecycle.version, blocked.lifecycle.version);
        assert!(replay.transition.is_none());
    }

    #[tokio::test]
    async fn lifecycle_transition_fences_versions_and_replays_one_exact_receipt() {
        let (db, event_bus, task) = seeded_ready_task().await;
        let service = TaskLifecycleService::new(Arc::clone(&db), event_bus);
        let input = TransitionLifecycleInput {
            task_id: task.id.clone(),
            expected_task_version: task.version,
            to_state: TaskLifecycleState::Active,
            cause: LifecycleCause::Actor(Actor::user(api_types::UserActionSource::Test)),
            reason_kind: Some("test_start".to_owned()),
            reason_ref: Some("start once".to_owned()),
            idempotency_key: "start:one:exact-request".to_owned(),
        };
        let first = service.transition(input.clone()).await.expect("transition");
        assert_eq!(first.lifecycle.version, 2);
        assert_eq!(first.task.lifecycle_state, TaskLifecycleState::Active);
        assert!(!first.transition.as_ref().unwrap().replayed);

        let replay = service.transition(input.clone()).await.expect("replay");
        assert!(replay.transition.as_ref().unwrap().replayed);
        assert_eq!(
            replay.transition.as_ref().unwrap().transition_id,
            first.transition.as_ref().unwrap().transition_id
        );

        let mut conflicting = input.clone();
        conflicting.cause = LifecycleCause::Actor(Actor::user(api_types::UserActionSource::Api));
        assert!(matches!(
            service.transition(conflicting).await,
            Err(ServiceError::Db(db::DbError::IdempotencyConflict))
        ));

        let mut stale = input;
        stale.idempotency_key = "start:stale:request".to_owned();
        stale.to_state = TaskLifecycleState::Blocked;
        assert!(matches!(
            service.transition(stale).await,
            Err(ServiceError::Db(db::DbError::TaskVersionConflict { .. }))
        ));

        assert!(TaskIntegrationOperationRepo::begin(
            &*db,
            CreateTaskIntegrationOperation {
                id: new_uuid_v4(),
                task_id: task.id.clone(),
                repo_id: None,
                repository_merge_batch_id: None,
                kind: TaskIntegrationOperationKind::TaskMerge,
                owner_id: "no-gate-admission".to_owned(),
                gate_evaluation_id: None,
                remote_waiting: false,
                parent_operation_id: None,
                created_at: now_rfc3339(),
            },
        )
        .await
        .is_err());
        assert!(service
            .transition(TransitionLifecycleInput {
                task_id: task.id,
                expected_task_version: first.task.version,
                to_state: TaskLifecycleState::ReadyToMerge,
                cause: LifecycleCause::Actor(Actor::user(api_types::UserActionSource::Test)),
                reason_kind: Some("test_bypass".to_owned()),
                reason_ref: Some("no GateEvaluation".to_owned()),
                idempotency_key: "merge-readiness:no-gate".to_owned(),
            })
            .await
            .is_err());
    }

    #[tokio::test]
    async fn concurrent_lifecycle_transitions_commit_one_version_fenced_winner() {
        let (db, event_bus, task) = seeded_ready_task().await;
        let service = TaskLifecycleService::new(Arc::clone(&db), event_bus);
        let input = |idempotency_key: &str| TransitionLifecycleInput {
            task_id: task.id.clone(),
            expected_task_version: task.version,
            to_state: TaskLifecycleState::Active,
            cause: LifecycleCause::Actor(Actor::user(api_types::UserActionSource::Test)),
            reason_kind: Some("concurrent_start".to_owned()),
            reason_ref: Some(idempotency_key.to_owned()),
            idempotency_key: idempotency_key.to_owned(),
        };
        let (left, right) = tokio::join!(
            service.transition(input("concurrent-transition:left")),
            service.transition(input("concurrent-transition:right")),
        );
        assert_ne!(left.is_ok(), right.is_ok());
        let loser = if left.is_err() { left } else { right };
        assert!(matches!(
            loser,
            Err(ServiceError::Db(
                db::DbError::TaskVersionConflict { .. } | db::DbError::VersionConflict
            ))
        ));
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("lifecycle lookup")
            .expect("lifecycle exists");
        assert_eq!(lifecycle.state, TaskLifecycleState::Active);
        assert_eq!(lifecycle.version, 2);
        let transition_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM task_lifecycle_transition WHERE task_id = ?")
                .bind(&task.id)
                .fetch_one(db.pool())
                .await
                .expect("lifecycle transition count");
        assert_eq!(transition_count, 1);
        let lifecycle_event_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE event_type = 'task.lifecycle_changed' AND scope_id = ?",
        )
        .bind(&task.id)
        .fetch_one(db.pool())
        .await
        .expect("lifecycle event count");
        assert_eq!(lifecycle_event_count, 1);
    }

    #[tokio::test]
    async fn execution_activation_receipts_are_version_scoped_and_replay_exactly() {
        let (db, event_bus, task) = seeded_ready_task().await;
        let service = TaskLifecycleService::new(Arc::clone(&db), Arc::clone(&event_bus));
        let executor = || LifecycleCause::System(api_types::SystemComponent::Executor);
        let transition_input = |planned: &db::TransitionTaskLifecycle| TransitionLifecycleInput {
            task_id: planned.task_id.clone(),
            expected_task_version: planned.expected_task_version,
            to_state: planned.to_state,
            cause: executor(),
            reason_kind: planned.reason_kind.clone(),
            reason_ref: planned.reason_ref.clone(),
            idempotency_key: planned.idempotency_key.clone(),
        };

        let ready = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("Ready lifecycle loads")
            .expect("Ready lifecycle exists");
        let first_plan = service
            .plan_execution_activation(&task, &ready)
            .await
            .expect("Ready activation plans");
        assert_eq!(first_plan.len(), 1);
        assert_eq!(
            first_plan[0].idempotency_key,
            format!("execution-start:{}:active:{}", task.id, ready.version)
        );
        let first = service
            .transition(transition_input(&first_plan[0]))
            .await
            .expect("Ready transitions to Active");
        let original_receipt = first.transition.expect("durable activation receipt");
        assert!(!original_receipt.replayed);

        // Replaying the same exact request after an uncertain response returns
        // the original receipt and does not append a second DomainEvent.
        let replay = service
            .transition(transition_input(&first_plan[0]))
            .await
            .expect("same transition request replays");
        let replay_receipt = replay.transition.expect("replayed receipt");
        assert!(replay_receipt.replayed);
        assert_eq!(replay_receipt.transition_id, original_receipt.transition_id);
        assert!(replay_receipt.event.is_none());
        assert_eq!(replay.task.version, task.version + 1);
        assert_eq!(replay.lifecycle.state, TaskLifecycleState::Active);

        for index in 0..2 {
            let current_task = TaskRepo::get_by_id(&*db, &task.id, false)
                .await
                .expect("Task reload succeeds")
                .expect("Task exists");
            let active = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
                .await
                .expect("Active lifecycle loads")
                .expect("lifecycle exists");
            assert_eq!(active.state, TaskLifecycleState::Active);
            let blocked = service
                .transition(TransitionLifecycleInput {
                    task_id: task.id.clone(),
                    expected_task_version: current_task.version,
                    to_state: TaskLifecycleState::Blocked,
                    cause: executor(),
                    reason_kind: Some("test_block".to_owned()),
                    reason_ref: Some(format!("activation-cycle:{index}")),
                    idempotency_key: format!("activation-cycle:{index}:blocked"),
                })
                .await
                .expect("Active leaves for Blocked");
            assert_eq!(blocked.task.version, current_task.version + 1);
            assert_eq!(blocked.lifecycle.version, active.version + 1);

            let blocked_plan = service
                .plan_execution_activation(&blocked.task, &blocked.lifecycle)
                .await
                .expect("Blocked activation plans");
            assert_eq!(blocked_plan.len(), 1);
            assert_eq!(
                blocked_plan[0].idempotency_key,
                format!(
                    "execution-start:{}:active:{}",
                    task.id, blocked.lifecycle.version
                )
            );
            assert_ne!(
                blocked_plan[0].idempotency_key, first_plan[0].idempotency_key,
                "a later legal Active transition has a distinct receipt key"
            );
            let activated = service
                .transition(transition_input(&blocked_plan[0]))
                .await
                .expect("Blocked transitions to Active");
            assert_eq!(activated.task.version, blocked.task.version + 1);
            assert_eq!(activated.lifecycle.version, blocked.lifecycle.version + 1);
            assert_eq!(activated.lifecycle.state, TaskLifecycleState::Active);
        }

        let current_task = TaskRepo::get_by_id(&*db, &task.id, false)
            .await
            .expect("Task reload succeeds")
            .expect("Task exists");
        let current_lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("lifecycle reload succeeds")
            .expect("lifecycle exists");
        assert_eq!(current_task.version, task.version + 5);
        assert_eq!(current_lifecycle.version, 6);
        assert_eq!(current_lifecycle.state, TaskLifecycleState::Active);

        // Reusing the old activation key for a different edge remains a hard
        // conflict; it cannot authorize a new transition from the current state.
        let mut changed_reuse = transition_input(&first_plan[0]);
        changed_reuse.to_state = TaskLifecycleState::Blocked;
        let conflict = service
            .transition(changed_reuse)
            .await
            .expect_err("old receipt cannot authorize a different transition");
        assert!(matches!(
            conflict,
            ServiceError::Db(db::DbError::IdempotencyConflict)
        ));
        let after_conflict = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("lifecycle reload succeeds")
            .expect("lifecycle exists");
        assert_eq!(after_conflict, current_lifecycle);
        assert_eq!(
            TaskRepo::get_by_id(&*db, &task.id, false)
                .await
                .expect("Task reload succeeds")
                .expect("Task exists"),
            current_task
        );
        let transition_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM task_lifecycle_transition WHERE task_id = ?")
                .bind(&task.id)
                .fetch_one(db.pool())
                .await
                .expect("transition count loads");
        let lifecycle_event_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE event_type = 'task.lifecycle_changed' AND scope_id = ?",
        )
        .bind(&task.id)
        .fetch_one(db.pool())
        .await
        .expect("lifecycle event count loads");
        assert_eq!(transition_count, 5);
        assert_eq!(lifecycle_event_count, 5);
    }

    #[tokio::test]
    async fn backlog_execution_activation_binds_both_keys_to_source_versions() {
        let (db, event_bus, task) = seeded_task(TaskLifecycleState::Backlog).await;
        let service = TaskLifecycleService::new(Arc::clone(&db), event_bus);
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("Backlog lifecycle loads")
            .expect("lifecycle exists");
        let plan = service
            .plan_execution_activation(&task, &lifecycle)
            .await
            .expect("Backlog activation plans");
        assert_eq!(plan.len(), 2);
        assert_eq!(
            plan[0].idempotency_key,
            format!("execution-start:{}:backlog:{}", task.id, lifecycle.version)
        );
        assert_eq!(
            plan[1].idempotency_key,
            format!(
                "execution-start:{}:active:{}",
                task.id,
                lifecycle.version + 1
            )
        );
        assert_ne!(plan[0].idempotency_key, plan[1].idempotency_key);
    }

    #[tokio::test]
    async fn gate_evaluations_are_deterministic_immutable_and_revision_scoped() {
        let (db, event_bus, task) = seeded_ready_task().await;
        let engine = GateEngine::new(Arc::clone(&db), event_bus);
        let gate = engine
            .create_gate(&task.id, "validation", GateScopeKind::Task, &task.id)
            .await
            .expect("Gate");
        let requirement = ValidationRequirement {
            validation_run_id: "missing-run".to_owned(),
            evidence_id: "missing-evidence".to_owned(),
            evidence_digest: "a".repeat(64),
            check_identity: "cargo-test".to_owned(),
            config_digest: "b".repeat(64),
            workspace_id: "workspace-exact".to_owned(),
            commit_sha: "c".repeat(40),
            workspace_snapshot_digest: "d".repeat(64),
            required_outcome: ValidationRunStatus::Passed,
        };
        let policy = |config_digest: &str| GatePolicyDocument {
            schema_version: 1,
            scope_requirement: None,
            review: None,
            validations: vec![ValidationRequirement {
                config_digest: config_digest.to_owned(),
                ..requirement.clone()
            }],
            decisions: Vec::new(),
            work_units: Vec::new(),
        };
        let first_policy = engine
            .revise_policy(&gate.id, None, policy(&requirement.config_digest))
            .await
            .expect("first immutable policy revision");
        let (first, concurrent) = tokio::join!(
            engine.evaluate_active(&gate.id),
            engine.evaluate_active(&gate.id)
        );
        let first = first.expect("evaluation with missing exact validation");
        let concurrent = concurrent.expect("concurrent evaluation deduplicates");
        assert_eq!(first.evaluation.outcome, GateEvaluationOutcome::Unsatisfied);
        assert_eq!(first.evaluation.id, concurrent.evaluation.id);
        assert_ne!(first.event.is_some(), concurrent.event.is_some());
        let replay = engine
            .evaluate_active(&gate.id)
            .await
            .expect("deduplicated replay");
        assert_eq!(replay.evaluation.id, first.evaluation.id);
        assert!(replay.event.is_none());

        let revised = engine
            .revise_policy(&gate.id, Some(1), policy(&"e".repeat(64)))
            .await
            .expect("second policy revision");
        assert_eq!(revised.revision, 2);
        let second = engine
            .evaluate_active(&gate.id)
            .await
            .expect("evaluation under new revision");
        assert_ne!(second.evaluation.id, first.evaluation.id);
        assert_eq!(second.evaluation.policy_revision, 2);

        let policy_update = sqlx::query(
            "UPDATE gate_policy_revision SET policy_json = '{}' WHERE gate_id = ? AND revision = ?",
        )
        .bind(&gate.id)
        .bind(first_policy.revision)
        .execute(db.pool())
        .await;
        assert!(policy_update.is_err());
        let evaluation_update =
            sqlx::query("UPDATE gate_evaluation SET outcome = 'satisfied' WHERE id = ?")
                .bind(&first.evaluation.id)
                .execute(db.pool())
                .await;
        assert!(evaluation_update.is_err());
    }

    #[tokio::test]
    async fn exact_validation_gate_moves_to_merge_ready_and_new_policy_revokes_stale_readiness() {
        let (db, event_bus, task) = seeded_ready_task().await;
        let lifecycle = TaskLifecycleService::new(Arc::clone(&db), Arc::clone(&event_bus));
        let _active = lifecycle
            .transition(TransitionLifecycleInput {
                task_id: task.id.clone(),
                expected_task_version: task.version,
                to_state: TaskLifecycleState::Active,
                cause: LifecycleCause::Actor(Actor::user(api_types::UserActionSource::Test)),
                reason_kind: Some("test_start".to_owned()),
                reason_ref: Some("begin deterministic validation".to_owned()),
                idempotency_key: "validation-gate:start-active".to_owned(),
            })
            .await
            .expect("Task becomes active");

        let workspace_id = new_uuid_v4();
        let now = now_rfc3339();
        WorkspaceRepo::create(
            &*db,
            CreateWorkspace {
                id: workspace_id.clone(),
                task_id: task.id.clone(),
                repo_id: task.repo_id.clone().expect("Task repository"),
                worktree_path: "/tmp/pr9-gate-workspace".to_owned(),
                branch: "task/pr9".to_owned(),
                status: WorkspaceStatus::Ready,
                before_sha: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Workspace");

        let run_id = new_uuid_v4();
        let evidence_id = new_uuid_v4();
        let summary = "{}".to_owned();
        let config_digest = sha256(summary.as_bytes());
        let commit_sha = "c".repeat(40);
        let snapshot_digest = "d".repeat(64);
        let check_identity = "cargo test -p services".to_owned();
        let run_event = event(
            "validation_run.started",
            "validation_run",
            &run_id,
            &task.id,
            "validation-run-started:test",
            &now,
        );
        let started = ValidationRunRepo::start_validation_run(
            &*db,
            CreateValidationRun {
                id: run_id.clone(),
                task_id: task.id.clone(),
                work_unit_id: None,
                caused_by_execution_id: None,
                check_identity: check_identity.clone(),
                command: "cargo test -p services".to_owned(),
                config_summary_json: summary,
                config_digest: config_digest.clone(),
                workspace_id: workspace_id.clone(),
                commit_sha: commit_sha.clone(),
                workspace_snapshot_digest: snapshot_digest.clone(),
                idempotency_key: "validation-run:pr9-exact-pass".to_owned(),
                catalog_check_id: None,
                definition_digest: None,
                run_origin: db::ValidationRunOrigin::LegacyCommand,
                check_request_id: None,
                started_at: now.clone(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            run_event,
        )
        .await
        .expect("ValidationRun starts");
        assert!(ValidationRunRepo::claim_validation_run(
            &*db,
            &started.validation_run.id,
            "validation-test-owner",
            &now,
            "2099-01-01T00:00:00Z",
        )
        .await
        .expect("ValidationRun claim"));

        let finished_at = now_rfc3339();
        let evidence_content = serde_json::json!({
            "validation_run_id": run_id,
            "task_id": task.id,
            "check_identity": check_identity,
            "command": "cargo test -p services",
            "config_digest": config_digest,
            "workspace_id": workspace_id,
            "commit_sha": commit_sha,
            "workspace_snapshot_digest": snapshot_digest,
            "status": "passed",
            "exit_code": 0,
            "started_at": started.validation_run.started_at,
            "finished_at": finished_at,
        })
        .to_string();
        let evidence_digest = sha256(evidence_content.as_bytes());
        let _completion = ValidationRunRepo::finish_validation_run(
            &*db,
            FinishValidationRun {
                id: run_id.clone(),
                claim_owner: "validation-test-owner".to_owned(),
                status: ValidationRunStatus::Passed,
                exit_code: Some(0),
                finished_at: finished_at.clone(),
                logs_ref: format!("validation-evidence://{evidence_id}"),
                evidence: vec![CreateEvidence {
                    id: evidence_id.clone(),
                    task_id: task.id.clone(),
                    validation_run_id: run_id.clone(),
                    evidence_key: "check-output".to_owned(),
                    kind: "deterministic_check_output".to_owned(),
                    content_json: evidence_content,
                    digest: evidence_digest.clone(),
                    created_at: finished_at.clone(),
                }],
                validation_report: None,
                events: vec![event(
                    "validation_run.completed",
                    "validation_run",
                    &run_id,
                    &task.id,
                    "validation-run-terminal:test",
                    &finished_at,
                )],
            },
        )
        .await
        .expect("ValidationRun completes");

        let gate_engine = GateEngine::new(Arc::clone(&db), Arc::clone(&event_bus));
        let gate = gate_engine
            .create_gate(&task.id, "merge_readiness", GateScopeKind::Task, &task.id)
            .await
            .expect("merge-readiness Gate");
        let policy = |policy_config_digest: &str| GatePolicyDocument {
            schema_version: 1,
            scope_requirement: None,
            review: None,
            validations: vec![ValidationRequirement {
                validation_run_id: run_id.clone(),
                evidence_id: evidence_id.clone(),
                evidence_digest: evidence_digest.clone(),
                check_identity: check_identity.clone(),
                config_digest: policy_config_digest.to_owned(),
                workspace_id: workspace_id.clone(),
                commit_sha: commit_sha.clone(),
                workspace_snapshot_digest: snapshot_digest.clone(),
                required_outcome: ValidationRunStatus::Passed,
            }],
            decisions: Vec::new(),
            work_units: Vec::new(),
        };
        gate_engine
            .revise_policy(&gate.id, None, policy(&config_digest))
            .await
            .expect("exact validation policy");
        let direct_evaluation = gate_engine
            .evaluate_active(&gate.id)
            .await
            .expect("explicit exact evaluation");
        assert_eq!(
            direct_evaluation.evaluation.outcome,
            GateEvaluationOutcome::Satisfied
        );
        let evaluation_event = direct_evaluation
            .event
            .as_ref()
            .expect("evaluation event is durable")
            .clone();
        assert_eq!(
            gate_engine
                .process_domain_event(&evaluation_event)
                .await
                .expect("replay applies exact GateEvaluation lifecycle effect"),
            0
        );
        let ready = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("lifecycle lookup")
            .expect("lifecycle");
        assert_eq!(ready.state, TaskLifecycleState::ReadyToMerge);
        let exact_evaluation_id = ready.reason_ref.clone().expect("GateEvaluation binding");
        assert_eq!(
            GateRepo::get_gate_evaluation(&*db, &exact_evaluation_id)
                .await
                .expect("evaluation lookup")
                .expect("evaluation")
                .outcome,
            GateEvaluationOutcome::Satisfied
        );

        let ready_task = TaskRepo::get_by_id(&*db, &task.id, false)
            .await
            .expect("Task lookup")
            .expect("Task");
        let same_evaluation_demotion = lifecycle
            .transition(TransitionLifecycleInput {
                task_id: task.id.clone(),
                expected_task_version: ready_task.version,
                to_state: TaskLifecycleState::Active,
                cause: LifecycleCause::GateEvaluation(exact_evaluation_id.clone()),
                reason_kind: Some("merge_readiness_rechecked".to_owned()),
                reason_ref: Some(exact_evaluation_id.clone()),
                idempotency_key: "gate-readiness:reject-same-evaluation-demotion".to_owned(),
            })
            .await;
        assert!(matches!(
            same_evaluation_demotion,
            Err(ServiceError::InvalidOperation { .. })
        ));

        let actor_demotion = lifecycle
            .transition(TransitionLifecycleInput {
                task_id: task.id.clone(),
                expected_task_version: ready_task.version,
                to_state: TaskLifecycleState::Active,
                cause: LifecycleCause::Actor(Actor::user(api_types::UserActionSource::Test)),
                reason_kind: Some("rework_requested".to_owned()),
                reason_ref: Some("review changed after readiness".to_owned()),
                idempotency_key: "gate-readiness:reject-actor-demotion".to_owned(),
            })
            .await;
        assert!(matches!(
            actor_demotion,
            Err(ServiceError::InvalidOperation { .. })
        ));

        let repository_set = TaskRepositorySetRepo::get_current(&*db, &task.id)
            .await
            .expect("current repository-set lookup")
            .expect("Task repository set");
        let repo_id = task.repo_id.clone().expect("Task primary repository");
        let writable_repository_count = repository_set
            .repositories
            .iter()
            .filter(|repository| {
                matches!(
                    repository.role,
                    db::TaskRepositoryRole::Primary | db::TaskRepositoryRole::Affected
                )
            })
            .count();
        let merge_batch_id = if writable_repository_count > 1 {
            let repository = repository_set
                .repositories
                .iter()
                .find(|repository| repository.repo_id == repo_id)
                .expect("primary repository is in the current set");
            let merge_batch_id = new_uuid_v4();
            let batch_now = now_rfc3339();
            let merge_batch = TaskRepositoryMergeBatch {
                id: merge_batch_id.clone(),
                task_id: task.id.clone(),
                gate_evaluation_id: exact_evaluation_id.clone(),
                repository_set_revision: repository_set.revision,
                repository_set_digest: Some(
                    repository_set
                        .digest
                        .clone()
                        .expect("current repository-set digest"),
                ),
                state: TaskRepositoryMergeBatchState::Integrating,
                version: 1,
                created_at: batch_now.clone(),
                updated_at: batch_now.clone(),
            };
            let merge_batch_repo = TaskRepositoryMergeBatchRepoRow {
                batch_id: merge_batch_id.clone(),
                task_id: task.id.clone(),
                repository_set_revision: repository_set.revision,
                repo_id: repo_id.clone(),
                position: repository.position,
                state: TaskRepositoryMergeBatchRepoState::Pending,
                work_unit_repository_integration_id: None,
                task_merge_operation_id: None,
                pr_metadata_id: None,
                before_sha: None,
                after_sha: None,
                created_at: batch_now.clone(),
                updated_at: batch_now,
            };
            TaskRepositoryMergeBatchRepo::create(
                &*db,
                &merge_batch,
                std::slice::from_ref(&merge_batch_repo),
            )
            .await
            .expect("exact repository merge batch");
            Some(merge_batch_id)
        } else {
            None
        };

        let merge_operation_id = new_uuid_v4();
        let merge_operation = TaskIntegrationOperationRepo::begin(
            &*db,
            CreateTaskIntegrationOperation {
                id: merge_operation_id.clone(),
                task_id: task.id.clone(),
                repo_id: Some(repo_id),
                repository_merge_batch_id: merge_batch_id,
                kind: TaskIntegrationOperationKind::TaskMerge,
                owner_id: "gate-scope-test".to_owned(),
                gate_evaluation_id: Some(exact_evaluation_id.clone()),
                remote_waiting: false,
                parent_operation_id: None,
                created_at: now_rfc3339(),
            },
        )
        .await
        .expect("exact merge admission");
        let merge_scope_policy = GatePolicyDocument {
            schema_version: 1,
            scope_requirement: Some(GateScopeRequirement::MergeOperation {
                operation_id: merge_operation.id.clone(),
                version: merge_operation.version,
                expected_status: merge_operation.status.to_string(),
                gate_evaluation_id: exact_evaluation_id.clone(),
            }),
            review: None,
            validations: Vec::new(),
            decisions: Vec::new(),
            work_units: Vec::new(),
        };
        let (merge_operation_gate, _) = gate_engine
            .create_gate_with_initial_policy(
                &task.id,
                "merge_operation_audit",
                GateScopeKind::MergeOperation,
                &merge_operation.id,
                merge_scope_policy,
            )
            .await
            .expect("merge-operation-scoped Gate");
        let merge_scope_evaluation = gate_engine
            .evaluate_active(&merge_operation_gate.id)
            .await
            .expect("merge operation Gate evaluation");
        assert_eq!(
            merge_scope_evaluation.evaluation.outcome,
            GateEvaluationOutcome::Satisfied
        );
        assert_eq!(merge_scope_evaluation.inputs.len(), 1);
        assert_eq!(
            merge_scope_evaluation.inputs[0].input_kind,
            "merge_operation"
        );
        assert_eq!(
            merge_scope_evaluation.inputs[0].input_id,
            merge_operation.id
        );
        assert!(GateRepo::gate_evaluation_inputs_are_current(
            &*db,
            &merge_scope_evaluation.evaluation.id
        )
        .await
        .expect("merge operation input currentness"));

        TaskIntegrationOperationRepo::finish(
            &*db,
            FinishTaskIntegrationOperation {
                id: merge_operation_id.clone(),
                expected_version: merge_operation.version,
                status: TaskIntegrationOperationStatus::Failed,
                result_event_id: None,
                updated_at: now_rfc3339(),
                finished_at: now_rfc3339(),
            },
        )
        .await
        .expect("merge operation failure is durable");
        assert!(!GateRepo::gate_evaluation_inputs_are_current(
            &*db,
            &merge_scope_evaluation.evaluation.id
        )
        .await
        .expect("finished merge makes the running input stale"));
        let merge_finished_event = db::DomainEventRepo::get_event_by_dedupe(
            &*db,
            &format!("task-merge-terminal:{merge_operation_id}"),
        )
        .await
        .expect("merge terminal event query")
        .expect("durable merge terminal event");
        assert_eq!(
            gate_engine
                .process_domain_event(&merge_finished_event)
                .await
                .expect("operation fact reevaluation"),
            1
        );
        let failed_scope_evaluation = GateRepo::get_gate_evaluation_for_cause(
            &*db,
            &merge_operation_gate.id,
            &merge_finished_event.id,
        )
        .await
        .expect("replayed exact operation-scoped evaluation")
        .expect("new evaluation for terminal operation state");
        assert_eq!(
            failed_scope_evaluation.outcome,
            GateEvaluationOutcome::Unsatisfied
        );

        assert_eq!(merge_finished_event.event_type, "task.lifecycle_changed");
        assert_eq!(
            serde_json::from_str::<Value>(&merge_finished_event.payload_json)
                .expect("merge lifecycle event payload")
                .get("task_merge_status")
                .and_then(Value::as_str),
            Some("failed")
        );
        let retry_service = crate::task_failure_retry::TaskFailureRetryService::new(
            Arc::clone(&db),
            Arc::clone(&event_bus),
        );
        assert_eq!(
            retry_service
                .process_domain_event(&merge_finished_event)
                .await
                .expect("real TaskMerge failure event creates and applies its exact retry receipt"),
            1
        );
        let reworked = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("Task lifecycle after merge failure rework")
            .expect("Task lifecycle");
        assert_eq!(reworked.state, TaskLifecycleState::Active);
        assert_eq!(
            reworked.reason_kind.as_deref(),
            Some("merge_failure_rework")
        );
        assert_eq!(
            reworked.reason_ref.as_deref(),
            Some(merge_operation_id.as_str())
        );
        assert_eq!(
            retry_service
                .process_domain_event(&merge_finished_event)
                .await
                .expect("merge failure event replay reuses its durable retry receipt"),
            1
        );
        let replayed_rework = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("Task lifecycle after merge failure replay")
            .expect("Task lifecycle");
        assert_eq!(replayed_rework.version, reworked.version);

        gate_engine
            .process_domain_event(&evaluation_event)
            .await
            .expect("replaying an already-applied GateEvaluation is a no-op");
        assert_eq!(
            TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
                .await
                .expect("lifecycle lookup")
                .expect("lifecycle")
                .state,
            TaskLifecycleState::Active,
            "replay must not reapply a previously committed lifecycle transition"
        );
        gate_engine
            .revise_policy(&gate.id, Some(1), policy(&"e".repeat(64)))
            .await
            .expect("new policy revision");
        let policy_event = db::DomainEventRepo::get_event_by_dedupe(
            &*db,
            &format!("gate.policy_revised:{}:policy:2", gate.id),
        )
        .await
        .expect("policy event query")
        .expect("policy event");
        gate_engine
            .process_domain_event(&policy_event)
            .await
            .expect("new policy evaluation");
        let revoked = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("lifecycle lookup")
            .expect("lifecycle");
        assert_eq!(revoked.state, TaskLifecycleState::Active);
        assert_ne!(
            revoked.reason_ref.as_deref(),
            Some(exact_evaluation_id.as_str())
        );

        let exact_validation = ValidationRequirement {
            validation_run_id: run_id.clone(),
            evidence_id: evidence_id.clone(),
            evidence_digest: evidence_digest.clone(),
            check_identity: check_identity.clone(),
            config_digest: config_digest.clone(),
            workspace_id: workspace_id.clone(),
            commit_sha: commit_sha.clone(),
            workspace_snapshot_digest: snapshot_digest.clone(),
            required_outcome: ValidationRunStatus::Passed,
        };
        let validation_policy = |requirement| GatePolicyDocument {
            schema_version: 1,
            scope_requirement: None,
            review: None,
            validations: vec![requirement],
            decisions: Vec::new(),
            work_units: Vec::new(),
        };
        let (validation_gate, _) = gate_engine
            .create_gate_with_initial_policy(
                &task.id,
                "validation_exactness_probe",
                GateScopeKind::Task,
                &task.id,
                validation_policy(exact_validation.clone()),
            )
            .await
            .expect("exact validation Gate");
        let exact = gate_engine
            .evaluate_active(&validation_gate.id)
            .await
            .expect("exact PASS validation and Evidence");
        assert_eq!(exact.evaluation.outcome, GateEvaluationOutcome::Satisfied);

        let mut mismatches = Vec::new();
        let mut wrong_check = exact_validation.clone();
        wrong_check.check_identity.push_str(" changed");
        mismatches.push(wrong_check);
        let mut wrong_config = exact_validation.clone();
        wrong_config.config_digest = "f".repeat(64);
        mismatches.push(wrong_config);
        let mut wrong_workspace = exact_validation.clone();
        wrong_workspace.workspace_id.push_str("-other");
        mismatches.push(wrong_workspace);
        let mut stale_commit = exact_validation.clone();
        stale_commit.commit_sha = "e".repeat(40);
        mismatches.push(stale_commit);
        let mut stale_snapshot = exact_validation.clone();
        stale_snapshot.workspace_snapshot_digest = "f".repeat(64);
        mismatches.push(stale_snapshot);
        let mut wrong_outcome = exact_validation;
        wrong_outcome.required_outcome = ValidationRunStatus::Failed;
        mismatches.push(wrong_outcome);

        for (policy_revision, requirement) in (1..).zip(mismatches) {
            gate_engine
                .revise_policy(
                    &validation_gate.id,
                    Some(policy_revision),
                    validation_policy(requirement),
                )
                .await
                .expect("append immutable mismatch policy");
            let evaluation = gate_engine
                .evaluate_active(&validation_gate.id)
                .await
                .expect("mismatched exact validation remains unsatisfied");
            assert_eq!(
                evaluation.evaluation.outcome,
                GateEvaluationOutcome::Unsatisfied
            );
        }

        let supplemental_run_id = new_uuid_v4();
        let supplemental_evidence_id = new_uuid_v4();
        let supplemental_check = "cargo fmt --all -- --check".to_owned();
        let supplemental_summary = r#"{"source":"lifecycle rework regression"}"#.to_owned();
        let supplemental_config_digest = sha256(supplemental_summary.as_bytes());
        let supplemental_now = now_rfc3339();
        let supplemental_started = ValidationRunRepo::start_validation_run(
            &*db,
            CreateValidationRun {
                id: supplemental_run_id.clone(),
                task_id: task.id.clone(),
                work_unit_id: None,
                caused_by_execution_id: None,
                check_identity: supplemental_check.clone(),
                command: supplemental_check.clone(),
                config_summary_json: supplemental_summary,
                config_digest: supplemental_config_digest.clone(),
                workspace_id: workspace_id.clone(),
                commit_sha: commit_sha.clone(),
                workspace_snapshot_digest: snapshot_digest.clone(),
                idempotency_key: "validation-run:lifecycle-rework-regression".to_owned(),
                catalog_check_id: None,
                definition_digest: None,
                run_origin: db::ValidationRunOrigin::LegacyCommand,
                check_request_id: None,
                started_at: supplemental_now.clone(),
                created_at: supplemental_now.clone(),
                updated_at: supplemental_now.clone(),
            },
            event(
                "validation_run.started",
                "validation_run",
                &supplemental_run_id,
                &task.id,
                "validation-run-started:lifecycle-rework-regression",
                &supplemental_now,
            ),
        )
        .await
        .expect("supplemental exact ValidationRun starts");
        assert!(ValidationRunRepo::claim_validation_run(
            &*db,
            &supplemental_run_id,
            "lifecycle-rework-owner",
            &supplemental_now,
            "2099-01-01T00:00:00Z",
        )
        .await
        .expect("supplemental ValidationRun claim"));
        let supplemental_finished = now_rfc3339();
        let supplemental_content = serde_json::json!({
            "validation_run_id": supplemental_run_id,
            "task_id": task.id,
            "check_identity": supplemental_check,
            "command": supplemental_check,
            "config_digest": supplemental_config_digest,
            "workspace_id": workspace_id,
            "commit_sha": commit_sha,
            "workspace_snapshot_digest": snapshot_digest,
            "status": "passed",
            "exit_code": 0,
            "started_at": supplemental_started.validation_run.started_at,
            "finished_at": supplemental_finished,
        })
        .to_string();
        let supplemental_evidence_digest = sha256(supplemental_content.as_bytes());
        ValidationRunRepo::finish_validation_run(
            &*db,
            FinishValidationRun {
                id: supplemental_run_id.clone(),
                claim_owner: "lifecycle-rework-owner".to_owned(),
                status: ValidationRunStatus::Passed,
                exit_code: Some(0),
                finished_at: supplemental_finished.clone(),
                logs_ref: format!("validation-evidence://{supplemental_evidence_id}"),
                evidence: vec![CreateEvidence {
                    id: supplemental_evidence_id.clone(),
                    task_id: task.id.clone(),
                    validation_run_id: supplemental_run_id.clone(),
                    evidence_key: "check-output".to_owned(),
                    kind: "deterministic_check_output".to_owned(),
                    content_json: supplemental_content,
                    digest: supplemental_evidence_digest.clone(),
                    created_at: supplemental_finished.clone(),
                }],
                validation_report: None,
                events: vec![event(
                    "validation_run.completed",
                    "validation_run",
                    &supplemental_run_id,
                    &task.id,
                    "validation-run-terminal:lifecycle-rework-regression",
                    &supplemental_finished,
                )],
            },
        )
        .await
        .expect("supplemental exact ValidationRun passes");
        let mut rework_policy = policy(&config_digest);
        rework_policy.validations.push(ValidationRequirement {
            validation_run_id: supplemental_run_id,
            evidence_id: supplemental_evidence_id,
            evidence_digest: supplemental_evidence_digest,
            check_identity: "cargo fmt --all -- --check".to_owned(),
            config_digest: sha256(br#"{"source":"lifecycle rework regression"}"#),
            workspace_id: workspace_id.clone(),
            commit_sha: commit_sha.clone(),
            workspace_snapshot_digest: snapshot_digest.clone(),
            required_outcome: ValidationRunStatus::Passed,
        });
        gate_engine
            .revise_policy(&gate.id, Some(2), rework_policy)
            .await
            .expect("new exact policy revalidates merge readiness");
        let readiness_policy_event = db::DomainEventRepo::get_event_by_dedupe(
            &*db,
            &format!("gate.policy_revised:{}:policy:3", gate.id),
        )
        .await
        .expect("policy event lookup")
        .expect("exact merge-readiness policy revision");
        assert_eq!(
            gate_engine
                .process_domain_event(&readiness_policy_event)
                .await
                .expect("new merge-readiness evaluation"),
            1
        );
        let readiness_evaluation =
            GateRepo::get_gate_evaluation_for_cause(&*db, &gate.id, &readiness_policy_event.id)
                .await
                .expect("GateEvaluation lookup")
                .expect("new exact satisfied evaluation");
        let readiness_evaluation_event_id: String = sqlx::query_scalar(
            "SELECT id FROM domain_event
             WHERE event_type = 'gate.evaluated' AND entity_id = ?",
        )
        .bind(&readiness_evaluation.id)
        .fetch_one(db.pool())
        .await
        .expect("durable GateEvaluation event");
        let readiness_evaluation_event =
            db::DomainEventRepo::get_event(&*db, &readiness_evaluation_event_id)
                .await
                .expect("GateEvaluation event lookup")
                .expect("GateEvaluation event");
        gate_engine
            .process_domain_event(&readiness_evaluation_event)
            .await
            .expect("exact satisfied GateEvaluation moves lifecycle to merge-ready");
        assert_eq!(
            TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
                .await
                .expect("lifecycle lookup")
                .expect("lifecycle")
                .state,
            TaskLifecycleState::ReadyToMerge
        );

        let failed_execution_id = new_uuid_v4();
        let (_, failed_execution_event) = ExecutionRepo::create_with_event(
            &*db,
            db::CreateExecution {
                id: failed_execution_id.clone(),
                task_id: task.id.clone(),
                agent_id: None,
                actor_ref: None,
                role: "implementer".to_owned(),
                status: db::ExecutionStatus::Failed,
                stop_reason: None,
                stopped_by: None,
                resume_policy: None,
                stopped_at: None,
                parent_execution_id: None,
                harness_session_id: None,
                agent_message_id: None,
                last_activity_at: None,
                summary: None,
                logs_path: None,
                before_sha: None,
                after_sha: None,
                error: Some("exact post-readiness execution failure".to_owned()),
                executor_config_snapshot_json: None,
                workspace_id: None,
                created_at: now_rfc3339(),
                updated_at: now_rfc3339(),
            },
            event(
                "execution.failed",
                "execution",
                &failed_execution_id,
                &task.id,
                "test:post-readiness-execution-failed",
                &now_rfc3339(),
            ),
        )
        .await
        .expect("exact failed Execution and source event");
        assert_eq!(
            crate::task_failure_retry::TaskFailureRetryService::new(
                Arc::clone(&db),
                Arc::clone(&event_bus),
            )
            .process_domain_event(&failed_execution_event)
            .await
            .expect("exact retry receipt reopens merge-ready Task"),
            1
        );
        let reworked = TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("reworked lifecycle lookup")
            .expect("reworked lifecycle");
        assert_eq!(reworked.state, TaskLifecycleState::Active);
        assert_eq!(reworked.reason_kind.as_deref(), Some("failure_rework"));
        assert_eq!(
            reworked.reason_ref.as_deref(),
            Some(failed_execution_id.as_str())
        );
    }

    #[tokio::test]
    async fn lifecycle_operation_gate_pins_the_exact_transition_fact() {
        let (db, event_bus, task) = seeded_ready_task().await;
        let transition = TaskLifecycleService::new(Arc::clone(&db), Arc::clone(&event_bus))
            .transition(TransitionLifecycleInput {
                task_id: task.id.clone(),
                expected_task_version: task.version,
                to_state: TaskLifecycleState::Active,
                cause: LifecycleCause::Actor(Actor::user(api_types::UserActionSource::Test)),
                reason_kind: Some("test_start".to_owned()),
                reason_ref: Some("operation-scoped Gate fixture".to_owned()),
                idempotency_key: "lifecycle-operation-gate:start".to_owned(),
            })
            .await
            .expect("Task becomes active");
        let transition_id = transition
            .transition
            .expect("durable transition receipt")
            .transition_id;
        let fact = TaskLifecycleRepo::get_task_lifecycle_transition_fact(&*db, &transition_id)
            .await
            .expect("transition fact lookup")
            .expect("transition fact");
        let policy = GatePolicyDocument {
            schema_version: 1,
            scope_requirement: Some(GateScopeRequirement::LifecycleOperation {
                transition_id: fact.id.clone(),
                from_state: fact.from_state.to_string(),
                to_state: fact.to_state.to_string(),
                from_version: fact.from_version,
                to_version: fact.to_version,
                cause_kind: fact.cause_kind.clone(),
                cause_ref: fact.cause_ref.clone(),
                gate_evaluation_id: fact.gate_evaluation_id.clone(),
            }),
            review: None,
            validations: Vec::new(),
            decisions: Vec::new(),
            work_units: Vec::new(),
        };
        let engine = GateEngine::new(Arc::clone(&db), event_bus);
        let (gate, _) = engine
            .create_gate_with_initial_policy(
                &task.id,
                "lifecycle_operation_audit",
                GateScopeKind::LifecycleOperation,
                &transition_id,
                policy,
            )
            .await
            .expect("lifecycle-operation-scoped Gate");
        let evaluation = engine
            .evaluate_active(&gate.id)
            .await
            .expect("lifecycle operation evaluation");
        assert_eq!(
            evaluation.evaluation.outcome,
            GateEvaluationOutcome::Satisfied
        );
        assert_eq!(evaluation.inputs.len(), 1);
        assert_eq!(evaluation.inputs[0].input_kind, "lifecycle_operation");
        assert_eq!(evaluation.inputs[0].input_id, transition_id);
        assert_eq!(evaluation.inputs[0].input_version, fact.to_version);
        assert!(
            GateRepo::gate_evaluation_inputs_are_current(&*db, &evaluation.evaluation.id)
                .await
                .expect("lifecycle operation input currentness")
        );
    }

    #[tokio::test]
    async fn source_event_replay_after_policy_revision_keeps_its_original_evaluation() {
        let (db, event_bus, task) = seeded_ready_task().await;
        let now = now_rfc3339();
        let requirement = ValidationRequirement {
            validation_run_id: "missing-validation-run".to_owned(),
            evidence_id: "missing-evidence".to_owned(),
            evidence_digest: sha256(b"missing evidence"),
            check_identity: "cargo test -p services".to_owned(),
            config_digest: sha256(b"config one"),
            workspace_id: new_uuid_v4(),
            commit_sha: "a".repeat(40),
            workspace_snapshot_digest: sha256(b"workspace snapshot"),
            required_outcome: ValidationRunStatus::Passed,
        };
        let policy = |config_digest: &str| GatePolicyDocument {
            schema_version: 1,
            scope_requirement: None,
            review: None,
            validations: vec![ValidationRequirement {
                config_digest: config_digest.to_owned(),
                ..requirement.clone()
            }],
            decisions: Vec::new(),
            work_units: Vec::new(),
        };
        let engine = GateEngine::new(Arc::clone(&db), Arc::clone(&event_bus));
        let (gate, _) = engine
            .create_gate_with_initial_policy(
                &task.id,
                "validation_gate",
                GateScopeKind::Task,
                &task.id,
                policy(&requirement.config_digest),
            )
            .await
            .expect("Gate with exact missing validation ref");
        let source_event = db::DomainEventRepo::append_event(
            &*db,
            event(
                "validation_run.completed",
                "validation_run",
                "missing-validation-run",
                &task.id,
                "test:validation-source-event",
                &now,
            ),
        )
        .await
        .expect("durable source fact event");
        assert_eq!(
            engine
                .process_domain_event(&source_event)
                .await
                .expect("first exact evaluation"),
            1
        );
        let first = GateRepo::get_gate_evaluation_for_cause(&*db, &gate.id, &source_event.id)
            .await
            .expect("source evaluation lookup")
            .expect("source event has exact E1");
        assert_eq!(first.policy_revision, 1);

        engine
            .revise_policy(&gate.id, Some(1), policy(&sha256(b"config two")))
            .await
            .expect("new immutable policy revision");
        assert_eq!(
            engine
                .process_domain_event(&source_event)
                .await
                .expect("old source replay does not reevaluate under P2"),
            0
        );
        let policy_event = db::DomainEventRepo::get_event_by_dedupe(
            &*db,
            &format!("gate.policy_revised:{}:policy:2", gate.id),
        )
        .await
        .expect("policy event lookup")
        .expect("P2 event");
        assert_eq!(
            engine
                .process_domain_event(&policy_event)
                .await
                .expect("P2 event creates its own evaluation"),
            1
        );
        let second = GateRepo::get_gate_evaluation_for_cause(&*db, &gate.id, &policy_event.id)
            .await
            .expect("P2 evaluation lookup")
            .expect("P2 event has exact E2");
        assert_eq!(second.policy_revision, 2);
        assert_ne!(first.id, second.id);
    }

    fn sha256(input: &[u8]) -> String {
        hex::encode(sha2::Sha256::digest(input))
    }

    fn event(
        event_type: &str,
        entity_type: &str,
        entity_id: &str,
        task_id: &str,
        dedupe_key: &str,
        now: &str,
    ) -> CreateDomainEvent {
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: event_type.to_owned(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.to_owned(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: task_id.to_owned(),
            correlation_id: entity_id.to_owned(),
            causation_id: None,
            causation_depth: 1,
            dedupe_key: Some(dedupe_key.to_owned()),
            payload_json: serde_json::json!({"task_id": task_id, "entity_id": entity_id})
                .to_string(),
            created_at: now.to_owned(),
        }
    }
}
