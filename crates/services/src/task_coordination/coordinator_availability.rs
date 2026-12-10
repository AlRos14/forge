//! Owner-authorized availability probes for workspace-free coordinator wakes.
//! The durable intent binds one next wake attempt, never a worker grant.
use super::*;
use api_types::{CoordinatorAvailabilityRetryResponse, RetryCoordinatorAvailabilityRequest};
use db::{DomainEventRepo, ExecutionRepo, OrchestratorWakeRepo};

const PROBE_EVENT: &str = "orchestrator.availability_recheck_authorized";
const SOURCE_SQL: &str = "SELECT EXISTS(
 SELECT 1 FROM execution e
 JOIN orchestrator_wake_execution attempt ON attempt.execution_id=e.id
 JOIN orchestrator_wake w ON w.id=attempt.wake_id AND w.task_id=e.task_id
 JOIN task t ON t.id=e.task_id AND t.deleted_at IS NULL
 JOIN project p ON p.id=t.project_id
 JOIN user caller ON caller.id=?
 LEFT JOIN project_member m ON m.project_id=p.id AND m.user_id=caller.id
 JOIN task_coordination c ON c.task_id=t.id
 JOIN task_dispatch dispatch ON dispatch.task_id=t.id AND dispatch.state='running'
 JOIN task_lifecycle lifecycle ON lifecycle.task_id=t.id
 JOIN agent_current agent ON agent.id=e.actor_id AND agent.paused=0
 JOIN task_role role ON role.id=w.task_role_id AND role.task_id=t.id
 JOIN role_membership member ON member.task_role_id=role.id
   AND member.actor_kind='agent' AND member.actor_id=agent.id AND member.status='active'
 JOIN task_role_capability_configuration configuration ON configuration.task_role_id=role.id
 WHERE e.id=? AND w.id=? AND t.id=? AND e.status='failed'
   AND e.work_unit_id IS NULL AND w.work_unit_id IS NULL
   AND e.actor_kind='agent' AND e.agent_id=agent.id
   AND w.actor_kind=e.actor_kind AND w.actor_id=e.actor_id
   AND c.coordinator_task_role_id=role.id AND c.coordinator_actor_kind=e.actor_kind
   AND c.coordinator_actor_id=e.actor_id AND c.revoked_at IS NULL
   AND c.team_stale=0 AND c.mode!='manual' AND c.turn_count<c.max_turns
   AND e.role=role.role AND role.version=w.task_role_version
   AND EXISTS(SELECT 1 FROM json_each(configuration.configuration_json,'$.capabilities') WHERE value='orchestration')
   AND json_extract(e.executor_config_snapshot_json,'$.profile_id')=agent.profile_id
   AND json_extract(e.executor_config_snapshot_json,'$.routing.disposition.failure_class')='executor_unavailable'
   AND (caller.is_admin=1 OR agent.owner_id=caller.id)
   AND (caller.is_admin=1 OR m.role='admin' OR (m.role='owner' AND p.owner_id=caller.id))
   AND lifecycle.state IN ('ready','active','blocked')
   AND (lifecycle.state!='blocked' OR (lifecycle.reason_kind='executor_unavailable' AND lifecycle.reason_ref=e.id))
   AND w.state IN ('running','pending') AND w.lease_owner IS NULL
   AND w.attempt_count=attempt.attempt_number
   AND (w.current_attempt IS NULL OR w.current_attempt=attempt.attempt_number)
   AND NOT EXISTS(SELECT 1 FROM execution active WHERE active.task_id=t.id
       AND active.role=e.role AND active.status='running')
   AND NOT EXISTS(SELECT 1 FROM execution newer WHERE newer.task_id=e.task_id
       AND newer.role=e.role AND newer.actor_kind=e.actor_kind AND newer.actor_id=e.actor_id
       AND (newer.created_at>e.created_at OR (newer.created_at=e.created_at AND newer.id>e.id)))
   AND NOT EXISTS(SELECT 1 FROM domain_event uncertain WHERE uncertain.entity_id=e.id
       AND uncertain.event_type='execution.provider_start_uncertain')
)";

#[derive(Serialize, Deserialize)]
struct ProbeIntent {
    request_digest: String,
    user_id: String,
    task_id: String,
    task_version: i64,
    authorization_version: i64,
    wake_id: String,
    source_execution_id: String,
    profile_id: String,
    next_attempt: i64,
}

impl TaskCoordinationService {
    pub async fn coordinator_availability_recovery(
        &self,
        task_id: &str,
        user_id: &str,
    ) -> Result<Option<CoordinatorAvailabilityRetryResponse>> {
        let (task, _) = self
            .collaboration
            .authorize_source(
                task_id,
                &CollaborationActorSource::Human(user_id.to_owned()),
            )
            .await?;
        let source: Option<String> = sqlx::query_scalar(
            "SELECT e.id FROM orchestrator_wake w
             JOIN orchestrator_wake_execution attempt ON attempt.wake_id=w.id
               AND attempt.attempt_number=w.attempt_count
             JOIN execution e ON e.id=attempt.execution_id AND e.task_id=w.task_id
             JOIN task_coordination coordination ON coordination.task_id=w.task_id
               AND coordination.coordinator_task_role_id=w.task_role_id
               AND coordination.coordinator_actor_kind=e.actor_kind
               AND coordination.coordinator_actor_id=e.actor_id
             WHERE w.task_id=? AND w.work_unit_id IS NULL AND e.work_unit_id IS NULL
               AND w.state IN ('running','pending') AND e.status='failed'
               AND json_extract(e.executor_config_snapshot_json,'$.routing.disposition.failure_class')='executor_unavailable'
               AND NOT EXISTS(SELECT 1 FROM execution newer WHERE newer.task_id=e.task_id
                 AND newer.role=e.role AND newer.actor_kind=e.actor_kind AND newer.actor_id=e.actor_id
                 AND (newer.created_at>e.created_at OR (newer.created_at=e.created_at AND newer.id>e.id)))
             ORDER BY e.created_at DESC LIMIT 1",
        ).bind(task_id).fetch_optional(self.db.pool()).await?;
        let Some(source) = source else {
            return Ok(None);
        };
        let execution = ExecutionRepo::get_by_id(&*self.db, &source)
            .await?
            .ok_or_else(|| ServiceError::not_found("execution", &source))?;
        let Some((wake, attempt)) =
            OrchestratorWakeRepo::get_orchestrator_wake_by_execution(&*self.db, &source).await?
        else {
            return Ok(None);
        };
        let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*self.db, task_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("TaskLifecycle", task_id))?;
        let coordination = self.require_coordination(task_id).await?;
        let eligible: bool = sqlx::query_scalar(SOURCE_SQL)
            .bind(user_id)
            .bind(&source)
            .bind(&wake.id)
            .bind(task_id)
            .fetch_one(self.db.pool())
            .await?;
        let queued: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM domain_event WHERE event_type=?
             AND scope_id=? AND json_extract(payload_json,'$.wake_id')=?
             AND json_extract(payload_json,'$.next_attempt')=?)",
        )
        .bind(PROBE_EVENT)
        .bind(task_id)
        .bind(&wake.id)
        .bind(attempt.attempt_number + 1)
        .fetch_one(self.db.pool())
        .await?;
        let reason = if queued {
            Some("The exact availability retry is already queued.".to_owned())
        } else if !eligible {
            Some("Retry requires the current owner, unchanged coordinator profile and authority, running dispatch, available turn budget, and no active coordinator attempt.".to_owned())
        } else {
            None
        };
        Ok(Some(CoordinatorAvailabilityRetryResponse {
            task_id: task.id,
            execution_id: source,
            wake_id: wake.id,
            task_version: task.version,
            lifecycle_version: lifecycle.version,
            wake_version: wake.version,
            authorization_version: coordination.authorization_version,
            retry_at: match crate::executor_availability::executor_availability_hint(&execution) {
                crate::executor_availability::ExecutorAvailabilityHint::RetryAt(at) => {
                    Some(at.to_rfc3339())
                }
                _ => None,
            },
            can_retry_now: eligible && !queued,
            reason,
        }))
    }

    pub async fn retry_coordinator_availability(
        &self,
        task_id: &str,
        user_id: &str,
        input: RetryCoordinatorAvailabilityRequest,
    ) -> Result<()> {
        if input.idempotency_key.trim().is_empty() || input.idempotency_key.len() > 256 {
            return Err(invalid_plan("A bounded availability retry key is required"));
        }
        self.collaboration
            .authorize_source(
                task_id,
                &CollaborationActorSource::Human(user_id.to_owned()),
            )
            .await?;
        let digest = sha256_hex(
            canonical_json(&json!({"task_id":task_id,"user_id":user_id,"input":&input}))?
                .as_bytes(),
        );
        let event_key = format!(
            "{PROBE_EVENT}:{task_id}:{user_id}:{}",
            input.idempotency_key
        );
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let owner: bool=sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task t JOIN project p ON p.id=t.project_id
             JOIN user caller ON caller.id=? LEFT JOIN project_member m ON m.project_id=p.id AND m.user_id=caller.id
             JOIN task_coordination c ON c.task_id=t.id JOIN agent_current a ON a.id=c.coordinator_actor_id
             WHERE t.id=? AND t.deleted_at IS NULL AND (caller.is_admin=1 OR a.owner_id=caller.id)
               AND (caller.is_admin=1 OR m.role='admin' OR (m.role='owner' AND p.owner_id=caller.id)))"
        ).bind(user_id).bind(task_id).fetch_one(&mut *tx).await?;
        if !owner {
            return Err(output_not_permitted("Only the current Project owner/admin who owns the Agent account may retry the coordinator"));
        }
        if let Some(payload) = sqlx::query_scalar::<_, String>(
            "SELECT payload_json FROM domain_event WHERE dedupe_key=?",
        )
        .bind(&event_key)
        .fetch_optional(&mut *tx)
        .await?
        {
            let intent: ProbeIntent = serde_json::from_str(&payload)
                .map_err(|_| invalid_plan("Invalid saved availability intent"))?;
            return if intent.request_digest == digest {
                Ok(())
            } else {
                Err(db::DbError::IdempotencyConflict.into())
            };
        }
        let eligible: bool = sqlx::query_scalar(SOURCE_SQL)
            .bind(user_id)
            .bind(&input.execution_id)
            .bind(&input.wake_id)
            .bind(task_id)
            .fetch_one(&mut *tx)
            .await?;
        let versions: Option<(i64,i64,i64,i64,i64,String)>=sqlx::query_as(
            "SELECT t.version,l.version,w.version,c.authorization_version,w.attempt_count,a.profile_id
             FROM task t JOIN task_lifecycle l ON l.task_id=t.id JOIN task_coordination c ON c.task_id=t.id
             JOIN orchestrator_wake w ON w.task_id=t.id AND w.id=?
             JOIN agent_current a ON a.id=w.actor_id WHERE t.id=?"
        ).bind(&input.wake_id).bind(task_id).fetch_optional(&mut *tx).await?;
        let Some((
            task_version,
            lifecycle_version,
            wake_version,
            authorization_version,
            attempt,
            profile_id,
        )) = versions
        else {
            return Err(db::DbError::VersionConflict.into());
        };
        if !eligible
            || (
                task_version,
                lifecycle_version,
                wake_version,
                authorization_version,
            ) != (
                input.expected_task_version,
                input.expected_lifecycle_version,
                input.expected_wake_version,
                input.expected_authorization_version,
            )
        {
            return Err(db::DbError::VersionConflict.into());
        }
        let queued: bool=sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM domain_event WHERE event_type=? AND scope_id=?
             AND json_extract(payload_json,'$.wake_id')=? AND json_extract(payload_json,'$.next_attempt')=?)"
        ).bind(PROBE_EVENT).bind(task_id).bind(&input.wake_id).bind(attempt+1).fetch_one(&mut *tx).await?;
        if queued {
            return Err(db::DbError::VersionConflict.into());
        }
        let now = now_rfc3339();
        let intent = ProbeIntent {
            request_digest: digest,
            user_id: user_id.to_owned(),
            task_id: task_id.to_owned(),
            task_version,
            authorization_version,
            wake_id: input.wake_id.clone(),
            source_execution_id: input.execution_id.clone(),
            profile_id,
            next_attempt: attempt + 1,
        };
        sqlx::query("UPDATE orchestrator_wake_execution SET state='failed',last_error='executor availability retry authorized',updated_at=?
                     WHERE wake_id=? AND attempt_number=? AND execution_id=?")
            .bind(&now).bind(&input.wake_id).bind(attempt).bind(&input.execution_id).execute(&mut *tx).await?;
        let changed=sqlx::query("UPDATE orchestrator_wake SET state='pending',available_at=?,current_attempt=NULL,
             lease_owner=NULL,lease_until=NULL,last_error='executor availability retry authorized',version=version+1,updated_at=?
             WHERE id=? AND version=?")
            .bind(&now).bind(&now).bind(&input.wake_id).bind(wake_version).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(db::DbError::VersionConflict.into());
        }
        let mut event = self.event(
            PROBE_EVENT,
            "execution",
            &input.execution_id,
            "human",
            Some(user_id),
            task_id,
            serde_json::to_value(intent)
                .map_err(|_| invalid_plan("Invalid availability intent"))?,
            &now,
        );
        event.dedupe_key = Some(event_key);
        let event = DomainEventRepo::append_event_in_tx(&*self.db, &mut tx, &event).await?;
        tx.commit().await?;
        self.domain_events.publish_committed(&event);
        Ok(())
    }
}

/// Only an exact persisted Human intent can bypass cached usage once. Normal
/// role, scope, lease, capability and provider-Start checks remain authoritative.
pub(crate) async fn coordinator_availability_probe_authorized(
    db: &SqliteDb,
    execution: &db::Execution,
) -> Result<bool> {
    if execution.work_unit_id.is_some() {
        return Ok(false);
    }
    let payload: Option<(String,String)>=sqlx::query_as(
        "SELECT event.payload_json,event.actor_id FROM orchestrator_wake_execution attempt
         JOIN orchestrator_wake wake ON wake.id=attempt.wake_id
         JOIN domain_event event ON event.event_type=? AND event.actor_type='human'
           AND event.entity_type='execution' AND event.scope_type='task' AND event.scope_id=wake.task_id
           AND json_extract(event.payload_json,'$.wake_id')=wake.id
           AND json_extract(event.payload_json,'$.next_attempt')=attempt.attempt_number
         WHERE attempt.execution_id=? AND wake.task_id=? AND wake.current_attempt=attempt.attempt_number
           AND wake.attempt_count=attempt.attempt_number AND wake.state IN ('leased','start_requested','running')"
    ).bind(PROBE_EVENT).bind(&execution.id).bind(&execution.task_id).fetch_optional(db.pool()).await?;
    let Some((payload, actor_id)) = payload else {
        return Ok(false);
    };
    let Ok(intent) = serde_json::from_str::<ProbeIntent>(&payload) else {
        return Ok(false);
    };
    if intent.user_id != actor_id || intent.task_id != execution.task_id {
        return Ok(false);
    }
    let exact: bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM execution e
         JOIN execution source ON source.id=? AND source.task_id=e.task_id AND source.status='failed'
         JOIN orchestrator_wake_execution previous ON previous.execution_id=source.id AND previous.wake_id=?
           AND previous.attempt_number=?-1
         JOIN task t ON t.id=e.task_id AND t.version=? AND t.deleted_at IS NULL
         JOIN project p ON p.id=t.project_id JOIN user caller ON caller.id=?
         LEFT JOIN project_member m ON m.project_id=p.id AND m.user_id=caller.id
         JOIN task_coordination c ON c.task_id=t.id AND c.authorization_version=?
         JOIN task_dispatch dispatch ON dispatch.task_id=t.id AND dispatch.state='running'
         JOIN task_lifecycle lifecycle ON lifecycle.task_id=t.id
         JOIN agent_current a ON a.id=e.actor_id AND a.profile_id=? AND a.paused=0
         JOIN orchestrator_wake wake ON wake.id=previous.wake_id AND wake.task_id=t.id
         JOIN task_role role ON role.id=wake.task_role_id AND role.task_id=t.id
         JOIN role_membership member ON member.task_role_id=role.id
           AND member.actor_kind='agent' AND member.actor_id=a.id AND member.status='active'
         JOIN task_role_capability_configuration configuration ON configuration.task_role_id=role.id
         WHERE e.id=? AND e.work_unit_id IS NULL AND source.work_unit_id IS NULL
           AND e.status='running'
           AND source.actor_kind=e.actor_kind AND source.actor_id=e.actor_id AND source.role=e.role
           AND e.actor_kind='agent' AND e.agent_id=a.id
           AND e.role=role.role AND role.version=wake.task_role_version
           AND c.coordinator_task_role_id=role.id
           AND EXISTS(SELECT 1 FROM json_each(configuration.configuration_json,'$.capabilities') WHERE value='orchestration')
           AND c.coordinator_actor_kind=e.actor_kind AND c.coordinator_actor_id=e.actor_id
           AND c.revoked_at IS NULL AND c.team_stale=0 AND c.mode!='manual'
           AND lifecycle.state IN ('ready','active','blocked')
           AND (lifecycle.state!='blocked' OR (lifecycle.reason_kind='executor_unavailable' AND lifecycle.reason_ref=source.id))
           AND json_extract(e.executor_config_snapshot_json,'$.profile_id')=a.profile_id
           AND json_extract(source.executor_config_snapshot_json,'$.profile_id')=a.profile_id
           AND json_extract(source.executor_config_snapshot_json,'$.routing.disposition.failure_class')='executor_unavailable'
           AND (caller.is_admin=1 OR a.owner_id=caller.id)
           AND (caller.is_admin=1 OR m.role='admin' OR (m.role='owner' AND p.owner_id=caller.id))
           AND NOT EXISTS(SELECT 1 FROM domain_event uncertain WHERE uncertain.entity_id IN (source.id,e.id)
               AND uncertain.event_type='execution.provider_start_uncertain'))"
    ).bind(&intent.source_execution_id).bind(&intent.wake_id).bind(intent.next_attempt).bind(intent.task_version)
        .bind(&intent.user_id).bind(intent.authorization_version).bind(&intent.profile_id).bind(&execution.id)
        .fetch_one(db.pool()).await?;
    Ok(exact)
}
