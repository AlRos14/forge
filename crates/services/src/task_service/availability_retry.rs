//! Explicit Human availability probes. The immutable intent precedes child
//! admission; the existing exact follow-up receipt binds it to at most one
//! Execution, including after a crash. It grants no work or session authority.
use super::*;
use api_types::{ExecutionAvailabilityRetryResponse, RetryExecutionAvailabilityRequest};
use db::{DomainEventRepo, TaskLifecycleRepo, WorkUnitExecutionRepo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const PROBE_EVENT: &str = "execution.availability_recheck_authorized";

#[derive(Serialize, Deserialize)]
struct AvailabilityProbeIntent {
    request_digest: String,
    user_id: String,
    parent_execution_id: String,
    work_unit_id: String,
    work_unit_version: i64,
    agent_id: String,
    profile_id: String,
    role: String,
    follow_up_key: String,
}

impl TaskService {
    /// A preview is advisory. POST revalidates owner, versions and exact source
    /// under the intent write lock; child admission and Start keep their own fences.
    pub async fn execution_availability_retry(
        &self,
        execution_id: &str,
        user_id: &str,
    ) -> Result<ExecutionAvailabilityRetryResponse> {
        let parent = ExecutionRepo::get_by_id(&*self.db, execution_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("execution", execution_id))?;
        let task = TaskRepo::get_by_id(&*self.db, &parent.task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", &parent.task_id))?;
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*self.db, &task.id)
            .await?
            .ok_or_else(|| ServiceError::not_found("task lifecycle", &task.id))?;
        let is_current_failure = if let Some(unit_id) = parent.work_unit_id.as_deref() {
            if let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, unit_id).await? {
                unit.status == WorkUnitStatus::Open
                    && crate::executor_availability::work_unit_executor_availability(
                        &self.db, &unit,
                    )
                    .await?
                    .origin_execution_id()
                        == Some(parent.id.as_str())
            } else {
                false
            }
        } else {
            false
        };
        let mut response = ExecutionAvailabilityRetryResponse {
            execution_id: parent.id.clone(),
            work_unit_id: parent.work_unit_id.clone(),
            work_unit_version: parent.work_unit_version,
            task_version: task.version,
            lifecycle_version: lifecycle.version,
            can_retry_now: false,
            is_current_failure,
            retry_at: match crate::executor_availability::executor_availability_hint(&parent) {
                crate::executor_availability::ExecutorAvailabilityHint::RetryAt(at) => {
                    Some(at.to_rfc3339())
                }
                _ => None,
            },
            reason: None,
        };
        let reason = self.availability_retry_denial(&parent, user_id).await?;
        response.can_retry_now = reason.is_none();
        response.reason = reason;
        Ok(response)
    }

    async fn availability_retry_denial(
        &self,
        parent: &Execution,
        user_id: &str,
    ) -> Result<Option<String>> {
        let owner: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task t JOIN project p ON p.id=t.project_id
             JOIN user caller ON caller.id=? LEFT JOIN project_member m
               ON m.project_id=p.id AND m.user_id=caller.id
             WHERE t.id=? AND t.deleted_at IS NULL AND
               (caller.is_admin=1 OR m.role='admin' OR (m.role='owner' AND p.owner_id=caller.id)))",
        )
        .bind(user_id)
        .bind(&parent.task_id)
        .fetch_one(self.db.pool())
        .await?;
        if !owner {
            return Ok(Some(
                "Only a current Project owner or administrator can request an early retry"
                    .to_owned(),
            ));
        }
        if parent.status != ExecutionStatus::Failed
            || crate::executor_availability::executor_availability_hint(parent)
                == crate::executor_availability::ExecutorAvailabilityHint::NotApplicable
        {
            return Ok(Some(
                "This Execution has no typed executor-availability failure".to_owned(),
            ));
        }
        let snapshot: Value = serde_json::from_str(
            parent
                .executor_config_snapshot_json
                .as_deref()
                .unwrap_or("null"),
        )
        .unwrap_or(Value::Null);
        if snapshot.get("profile_id").and_then(Value::as_str).is_none() {
            return Ok(Some(
                "The source has no exact Agent profile identity".to_owned(),
            ));
        }
        let Some(unit_id) = parent.work_unit_id.as_deref() else {
            return Ok(Some(
                "This action requires an exact Agent WorkUnit".to_owned(),
            ));
        };
        let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, unit_id).await? else {
            return Ok(Some("The WorkUnit no longer exists".to_owned()));
        };
        if unit.status != WorkUnitStatus::Open
            || parent.work_unit_version != Some(unit.version)
            || unit.task_id != parent.task_id
            || unit.role != parent.role
            || unit.assigned_actor != parent.actor_ref()
        {
            return Ok(Some(
                "The exact open WorkUnit revision or Actor assignment has changed".to_owned(),
            ));
        }
        let availability =
            crate::executor_availability::work_unit_executor_availability(&self.db, &unit).await?;
        if availability.origin_execution_id() != Some(parent.id.as_str()) {
            return Ok(Some(
                "A newer attempt, assignment or Agent profile supersedes this failure".to_owned(),
            ));
        }
        if crate::executor_availability::execution_has_uncertain_provider_start(
            &self.db, &parent.id,
        )
        .await?
        {
            return Ok(Some(
                "The previous provider Start is uncertain and cannot be automatically repeated"
                    .to_owned(),
            ));
        }
        let Some(db::ActorRef::Agent(agent_id)) = unit.assigned_actor.as_ref() else {
            return Ok(Some("This WorkUnit has no assigned Agent".to_owned()));
        };
        let Some(agent) = AgentRepo::get_by_id(&*self.db, agent_id).await? else {
            return Ok(Some("The assigned Agent no longer exists".to_owned()));
        };
        if agent.paused {
            return Ok(Some("The assigned Agent is paused".to_owned()));
        }
        let account_access: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM user WHERE id=? AND (is_admin=1 OR id=?))",
        )
        .bind(user_id)
        .bind(agent.owner_id.as_deref())
        .fetch_one(self.db.pool())
        .await?;
        if !account_access {
            return Ok(Some(
                "The caller does not own this Agent account".to_owned(),
            ));
        }
        let eligible: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_role role JOIN role_membership member ON member.task_role_id=role.id
             WHERE role.task_id=? AND role.role=? AND member.actor_kind='agent' AND member.actor_id=? AND member.status='active')",
        ).bind(&unit.task_id).bind(&unit.role).bind(agent_id).fetch_one(self.db.pool()).await?;
        if !eligible {
            return Ok(Some(
                "The Agent is no longer an active member of this TaskRole".to_owned(),
            ));
        }
        if !crate::agent_capacity::has_running_execution_capacity(&self.db, &agent).await? {
            return Ok(Some(
                "The assigned Agent is already at execution capacity".to_owned(),
            ));
        }
        if crate::task_failure_retry::TaskFailureRetryService::has_exhausted_retry_budget(
            &self.db,
            &unit.task_id,
        )
        .await?
        {
            return Ok(Some(
                "The Task's ordinary failure-retry budget is exhausted".to_owned(),
            ));
        }
        let dispatch = TaskLifecycleRepo::get_task_dispatch(&*self.db, &unit.task_id).await?;
        if dispatch.is_none_or(|dispatch| dispatch.state != db::TaskDispatchState::Running) {
            return Ok(Some("Task dispatch must be running".to_owned()));
        }
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*self.db, &unit.task_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("task lifecycle", &unit.task_id))?;
        if !matches!(
            lifecycle.state,
            db::TaskLifecycleState::Backlog
                | db::TaskLifecycleState::Ready
                | db::TaskLifecycleState::Active
        ) && !(lifecycle.state == db::TaskLifecycleState::Blocked
            && lifecycle.reason_kind.as_deref() == Some("executor_unavailable")
            && lifecycle.reason_ref.as_deref() == Some(parent.id.as_str()))
        {
            return Ok(Some(
                "An unrelated Task lifecycle block prevents this retry".to_owned(),
            ));
        }
        if let Some(coordination) =
            db::TaskCoordinationRepo::get_task_coordination(&*self.db, &unit.task_id).await?
        {
            if coordination.revoked_at.is_some() || coordination.team_stale {
                return Ok(Some(
                    "Task coordination authorization was revoked or became stale".to_owned(),
                ));
            }
        }
        if let Some(session_id) = parent.harness_session_id.as_deref() {
            let reusable = execution::reusable_harness_session_for_agent(
                &self.db,
                parent,
                agent_id,
                parent.workspace_id.as_deref(),
            )
            .await?;
            if reusable.is_none() {
                let session = HarnessSessionRepo::get_by_id(&*self.db, session_id).await?;
                let safe_pending = session.is_some_and(|session| {
                    session.status == HarnessSessionStatus::Pending
                        && session
                            .external_session_id
                            .as_deref()
                            .is_none_or(|id| id.trim().is_empty())
                        && session.agent_id == *agent_id
                        && session.harness_kind == agent.executor_type
                        && session.profile_id.as_deref() == Some(agent.profile_id.as_str())
                        && session.workspace_id == parent.workspace_id
                });
                if !safe_pending {
                    return Ok(Some("The native session cannot safely resume or start a fresh availability attempt".to_owned()));
                }
            }
        }
        if ExecutionRepo::has_historical_session_ambiguity(&*self.db, &parent.id).await? {
            return Ok(Some(
                "Historical native session identity is ambiguous".to_owned(),
            ));
        }
        Ok(None)
    }

    /// Authorize one exact child without changing or erasing the parent's wait.
    pub async fn retry_execution_availability(
        &self,
        execution_id: &str,
        user_id: &str,
        input: RetryExecutionAvailabilityRequest,
    ) -> Result<LaunchExecutionResult> {
        if input.idempotency_key.trim().is_empty() || input.idempotency_key.len() > 256 {
            return Err(ServiceError::invalid_operation(
                "A bounded idempotency key is required",
            ));
        }
        let parent = ExecutionRepo::get_by_id(&*self.db, execution_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("execution", execution_id))?;
        let digest = hex::encode(Sha256::digest(
            serde_json::to_vec(&(user_id, execution_id, &input))
                .map_err(|error| ServiceError::invalid_operation(error.to_string()))?,
        ));
        let key = format!(
            "availability-recheck:{execution_id}:{}",
            hex::encode(Sha256::digest(input.idempotency_key.as_bytes()))
        );
        let event_key = format!("{PROBE_EVENT}:{key}");
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let owner: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task t JOIN project p ON p.id=t.project_id
             JOIN user caller ON caller.id=? LEFT JOIN project_member m ON m.project_id=p.id AND m.user_id=caller.id
             WHERE t.id=? AND t.deleted_at IS NULL AND
               (caller.is_admin=1 OR m.role='admin' OR (m.role='owner' AND p.owner_id=caller.id)))"
        ).bind(user_id).bind(&parent.task_id).fetch_one(&mut *tx).await?;
        if !owner {
            return Err(ServiceError::AuthorizationDenied {
                message: "A current Project owner or administrator must authorize this retry"
                    .to_owned(),
            });
        }
        let previous: Option<String> =
            sqlx::query_scalar("SELECT payload_json FROM domain_event WHERE dedupe_key=?")
                .bind(&event_key)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(previous) = previous {
            let intent: AvailabilityProbeIntent = serde_json::from_str(&previous)
                .map_err(|error| ServiceError::invalid_operation(error.to_string()))?;
            if intent.request_digest != digest {
                return Err(db::DbError::IdempotencyConflict.into());
            }
            tx.commit().await?;
            if let Some(receipt) =
                WorkUnitExecutionRepo::get_follow_up_execution_receipt(&*self.db, &key).await?
            {
                let execution = ExecutionRepo::get_by_id(&*self.db, &receipt.execution_id)
                    .await?
                    .filter(|child| {
                        child.parent_execution_id.as_deref() == Some(parent.id.as_str())
                            && child.task_id == parent.task_id
                    })
                    .ok_or_else(|| {
                        ServiceError::conflict(
                            "The retry receipt no longer resolves to its exact child",
                        )
                    })?;
                let task = TaskRepo::get_by_id(&*self.db, &parent.task_id, false)
                    .await?
                    .ok_or_else(|| ServiceError::not_found("task", &parent.task_id))?;
                let workspace = match execution.workspace_id.as_deref() {
                    Some(id) => WorkspaceRepo::get_by_id(&*self.db, id).await?,
                    None => None,
                };
                return Ok(LaunchExecutionResult {
                    task,
                    execution,
                    workspace,
                    idempotent_replay: true,
                });
            }
        } else {
            // Pool reads must not occur while holding the single SQLite writer.
            tx.rollback().await?;
        }
        let preview = self
            .execution_availability_retry(&parent.id, user_id)
            .await?;
        if !preview.can_retry_now {
            return Err(ServiceError::conflict(preview.reason.unwrap_or_else(
                || "Availability retry is not currently allowed".to_owned(),
            )));
        }
        if preview.task_version != input.expected_task_version
            || preview.lifecycle_version != input.expected_lifecycle_version
            || preview.work_unit_version != Some(input.expected_work_unit_version)
        {
            return Err(db::DbError::VersionConflict.into());
        }
        let agent_id = parent.agent_id.as_deref().ok_or_else(|| {
            ServiceError::invalid_operation("Availability retry requires an Agent")
        })?;
        let agent = AgentRepo::get_by_id(&*self.db, agent_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("agent", agent_id))?;
        let intent = AvailabilityProbeIntent {
            request_digest: digest,
            user_id: user_id.to_owned(),
            parent_execution_id: parent.id.clone(),
            work_unit_id: parent.work_unit_id.clone().ok_or_else(|| {
                ServiceError::invalid_operation("Availability retry requires a WorkUnit")
            })?,
            work_unit_version: input.expected_work_unit_version,
            agent_id: agent_id.to_owned(),
            profile_id: agent.profile_id.clone(),
            role: parent.role.clone(),
            follow_up_key: key.clone(),
        };
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let still_exact: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM execution e JOIN task t ON t.id=e.task_id
             JOIN project p ON p.id=t.project_id JOIN user caller ON caller.id=?
             LEFT JOIN project_member m ON m.project_id=p.id AND m.user_id=caller.id
             JOIN work_unit w ON w.id=e.work_unit_id JOIN agent_current a ON a.id=w.assigned_actor_id
             JOIN task_lifecycle lifecycle ON lifecycle.task_id=t.id JOIN task_dispatch dispatch ON dispatch.task_id=t.id
             JOIN task_role role ON role.task_id=t.id AND role.role=w.role
             JOIN role_membership member ON member.task_role_id=role.id AND member.actor_kind='agent' AND member.actor_id=a.id AND member.status='active'
             WHERE e.id=? AND t.deleted_at IS NULL AND t.version=? AND lifecycle.version=?
               AND w.version=? AND e.work_unit_version=w.version AND w.status='open' AND w.role=e.role
               AND w.assigned_actor_kind='agent' AND w.assigned_actor_id=e.actor_id AND e.agent_id=a.id AND a.profile_id=? AND a.paused=0
               AND (caller.is_admin=1 OR a.owner_id=caller.id)
               AND (caller.is_admin=1 OR m.role='admin' OR (m.role='owner' AND p.owner_id=caller.id))
               AND dispatch.state='running' AND (lifecycle.state IN ('backlog','ready','active') OR
                   (lifecycle.state='blocked' AND lifecycle.reason_kind='executor_unavailable' AND lifecycle.reason_ref=e.id))
               AND e.status='failed' AND json_extract(e.executor_config_snapshot_json,'$.routing.disposition.failure_class')='executor_unavailable'
               AND json_extract(e.executor_config_snapshot_json,'$.profile_id')=a.profile_id
               AND e.id=(SELECT id FROM execution latest WHERE latest.work_unit_id=w.id ORDER BY created_at DESC,rowid DESC LIMIT 1)
               AND NOT EXISTS(SELECT 1 FROM domain_event uncertain WHERE uncertain.entity_id=e.id AND uncertain.event_type='execution.provider_start_uncertain')
               AND NOT EXISTS(SELECT 1 FROM task_coordination c WHERE c.task_id=t.id AND (c.revoked_at IS NOT NULL OR c.team_stale=1)))"
        ).bind(user_id).bind(&parent.id).bind(input.expected_task_version).bind(input.expected_lifecycle_version)
            .bind(input.expected_work_unit_version).bind(&agent.profile_id).fetch_one(&mut *tx).await?;
        if !still_exact {
            return Err(db::DbError::VersionConflict.into());
        }
        let concurrent: Option<String> =
            sqlx::query_scalar("SELECT payload_json FROM domain_event WHERE dedupe_key=?")
                .bind(&event_key)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(payload) = concurrent {
            let existing: AvailabilityProbeIntent = serde_json::from_str(&payload)
                .map_err(|error| ServiceError::invalid_operation(error.to_string()))?;
            if existing.request_digest != intent.request_digest {
                return Err(db::DbError::IdempotencyConflict.into());
            }
        }
        let event = DomainEventRepo::append_event_in_tx(
            &*self.db,
            &mut tx,
            &CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: PROBE_EVENT.to_owned(),
                entity_type: "execution".to_owned(),
                entity_id: parent.id.clone(),
                actor_type: "human".to_owned(),
                actor_id: Some(user_id.to_owned()),
                scope_type: "task".to_owned(),
                scope_id: parent.task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: Some(event_key),
                payload_json: serde_json::to_string(&intent)
                    .map_err(|error| ServiceError::invalid_operation(error.to_string()))?,
                created_at: now_rfc3339(),
            },
        )
        .await?;
        tx.commit().await?;
        crate::domain_event_service::DomainEventService::publish_committed_hint(
            &self.event_bus,
            &event,
        );
        let unit = WorkUnitRepo::get_by_id(&*self.db, &intent.work_unit_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("work_unit", &intent.work_unit_id))?;
        self.follow_up_executor_unavailable(
            parent.id.clone(),
            crate::executor_availability::same_agent_retry_prompt(&unit),
            agent_id.to_owned(),
            key,
        )
        .await
    }

    /// The daemon flag comes only from this exact persisted Human intent and
    /// follow-up receipt, never from Agent config or model output.
    pub(crate) async fn execution_availability_probe_authorized(
        &self,
        execution: &Execution,
    ) -> Result<bool> {
        if execution.work_unit_id.is_none() {
            return crate::task_coordination::coordinator_availability_probe_authorized(
                &self.db, execution,
            )
            .await;
        }
        let row: Option<(String, String, String, String)> = sqlx::query_as(
            "SELECT event.payload_json,event.actor_id,receipt.parent_execution_id,receipt.idempotency_key
             FROM execution_follow_up_receipt receipt JOIN domain_event event
               ON event.dedupe_key=? || receipt.idempotency_key
             WHERE receipt.execution_id=? AND event.event_type=? AND event.actor_type='human'
               AND event.entity_type='execution' AND event.entity_id=receipt.parent_execution_id
               AND event.scope_type='task' AND event.scope_id=?",
        )
        .bind(format!("{PROBE_EVENT}:"))
        .bind(&execution.id)
        .bind(PROBE_EVENT)
        .bind(&execution.task_id)
        .fetch_optional(self.db.pool())
        .await?;
        let Some((payload, actor_id, parent_id, follow_up_key)) = row else {
            return Ok(false);
        };
        let Ok(intent) = serde_json::from_str::<AvailabilityProbeIntent>(&payload) else {
            return Ok(false);
        };
        let snapshot: Value = serde_json::from_str(
            execution
                .executor_config_snapshot_json
                .as_deref()
                .unwrap_or("null"),
        )
        .unwrap_or(Value::Null);
        if follow_up_key != intent.follow_up_key
            || actor_id != intent.user_id
            || execution.parent_execution_id.as_deref() != Some(parent_id.as_str())
            || parent_id != intent.parent_execution_id
            || execution.work_unit_id.as_deref() != Some(intent.work_unit_id.as_str())
            || execution.work_unit_version != Some(intent.work_unit_version)
            || execution.role != intent.role
            || execution.actor_ref() != Some(db::ActorRef::Agent(intent.agent_id.clone()))
            || snapshot.get("profile_id").and_then(Value::as_str)
                != Some(intent.profile_id.as_str())
        {
            return Ok(false);
        }
        let source_is_current: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM execution parent
             JOIN execution child ON child.parent_execution_id=parent.id
             JOIN work_unit w ON w.id=child.work_unit_id
             WHERE parent.id=? AND child.id=? AND parent.status='failed'
               AND json_extract(parent.executor_config_snapshot_json,
                   '$.routing.disposition.failure_class')='executor_unavailable'
               AND parent.work_unit_id=w.id AND parent.work_unit_version=w.version
               AND child.work_unit_version=w.version AND w.status='open'
               AND w.role=child.role AND w.assigned_actor_kind='agent'
               AND w.assigned_actor_id=child.actor_id AND child.agent_id=w.assigned_actor_id
               AND child.id=(SELECT id FROM execution latest WHERE latest.work_unit_id=w.id
                   ORDER BY created_at DESC,rowid DESC LIMIT 1)
               AND NOT EXISTS(SELECT 1 FROM domain_event uncertain
                   WHERE uncertain.entity_id IN (parent.id,child.id)
                     AND uncertain.event_type='execution.provider_start_uncertain'))",
        )
        .bind(&parent_id)
        .bind(&execution.id)
        .fetch_one(self.db.pool())
        .await?;
        if !source_is_current {
            return Ok(false);
        }
        let current_owner: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task t JOIN project p ON p.id=t.project_id JOIN user caller ON caller.id=?
             LEFT JOIN project_member m ON m.project_id=p.id AND m.user_id=caller.id
             JOIN agent_current a ON a.id=?
             WHERE t.id=? AND t.deleted_at IS NULL AND a.profile_id=?
               AND (caller.is_admin=1 OR a.owner_id=caller.id)
               AND (caller.is_admin=1 OR m.role='admin' OR (m.role='owner' AND p.owner_id=caller.id)))"
        ).bind(&intent.user_id).bind(&intent.agent_id).bind(&execution.task_id).bind(&intent.profile_id).fetch_one(self.db.pool()).await?;
        Ok(current_owner)
    }
}
