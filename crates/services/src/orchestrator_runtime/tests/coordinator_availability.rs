use super::tests::{completed_pr6_execution_fixture, Pr6CompletedExecutionFixture};
use super::*;
use crate::task_coordination::TaskCoordinationService;
use api_types::RetryCoordinatorAvailabilityRequest;
use db::{CreateDomainEvent, DomainEventRepo, OrchestratorWakeRepo, TaskLifecycleRepo};

async fn quota_fixture() -> (Pr6CompletedExecutionFixture, String) {
    let fixture = completed_pr6_execution_fixture(Vec::new()).await;
    let owner: String = sqlx::query_scalar(
        "SELECT owner_id FROM project WHERE id=(SELECT project_id FROM task WHERE id=?)",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.database.pool())
    .await
    .unwrap();
    let agent_id = fixture.execution.actor_id.as_ref().unwrap();
    let profile: String = sqlx::query_scalar("SELECT profile_id FROM agent_current WHERE id=?")
        .bind(agent_id)
        .fetch_one(fixture.database.pool())
        .await
        .unwrap();
    let mut snapshot: Value = serde_json::from_str(
        fixture
            .execution
            .executor_config_snapshot_json
            .as_deref()
            .unwrap(),
    )
    .unwrap();
    snapshot["profile_id"] = json!(profile);
    snapshot["routing"] = json!({"disposition":{"failure_class":"executor_unavailable","retry_at":"2099-01-01T00:00:00Z"}});
    sqlx::query("UPDATE execution SET status='failed',executor_config_snapshot_json=? WHERE id=?")
        .bind(snapshot.to_string())
        .bind(&fixture.execution.id)
        .execute(fixture.database.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE task_coordination SET mode='prepare_and_execute',coordinator_task_role_id=?,
        coordinator_actor_kind='agent',coordinator_actor_id=?,revoked_at=NULL,team_stale=0 WHERE task_id=?")
        .bind(&fixture.task_role_id).bind(agent_id).bind(&fixture.task_id).execute(fixture.database.pool()).await.unwrap();
    let dispatch = TaskLifecycleRepo::get_task_dispatch(&*fixture.database, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    if dispatch.state != db::TaskDispatchState::Running {
        TaskLifecycleRepo::transition_task_dispatch(
            &*fixture.database,
            db::TransitionTaskDispatch {
                task_id: fixture.task_id.clone(),
                operation: db::TaskDispatchOperation::Launch,
                state: db::TaskDispatchState::Running,
                expected_intent_version: dispatch.version,
                requested_by_kind: "human".to_owned(),
                requested_by_id: Some(owner.clone()),
                reason: None,
                idempotency_key: "quota-fixture-launch".to_owned(),
                request_digest: "a".repeat(64),
                receipt_id: new_uuid_v4(),
                created_at: now_rfc3339(),
            },
        )
        .await
        .unwrap();
    }
    DomainEventRepo::append_event(
        &*fixture.database,
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.failed".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: fixture.execution.id.clone(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .unwrap();
    (fixture, owner)
}

#[tokio::test]
async fn coordinator_availability_recovery_uses_live_wakes_and_the_exact_current_attempt() {
    let (fixture, _) = quota_fixture().await;
    let plan = sqlx::query(&format!("EXPLAIN QUERY PLAN {TERMINAL_WAKE_RECOVERY_SQL}"))
        .bind(10_i64)
        .fetch_all(fixture.database.pool())
        .await
        .unwrap();
    let first: String = plan[0].get("detail");
    assert!(
        first.contains("wake") && first.contains("idx_orchestrator_wake_active_recovery"),
        "{first}"
    );
    let matching: Vec<String> = sqlx::query_scalar(TERMINAL_WAKE_RECOVERY_SQL)
        .bind(10_i64)
        .fetch_all(fixture.database.pool())
        .await
        .unwrap();
    assert_eq!(
        matching.len(),
        1,
        "the exact terminal attempt remains recoverable"
    );
    sqlx::query("UPDATE orchestrator_wake SET current_attempt=NULL WHERE id=?")
        .bind(&fixture.wake.id)
        .execute(fixture.database.pool())
        .await
        .unwrap();
    let stale: Vec<String> = sqlx::query_scalar(TERMINAL_WAKE_RECOVERY_SQL)
        .bind(10_i64)
        .fetch_all(fixture.database.pool())
        .await
        .unwrap();
    assert!(
        stale.is_empty(),
        "a historical attempt cannot be recovered as current"
    );
}

#[tokio::test]
async fn coordinator_availability_recovers_a_terminal_wake_without_redelivering_its_event() {
    let (fixture, _) = quota_fixture().await;
    fixture.runtime.recover_terminal_wakes(10).await.unwrap();
    let wake = OrchestratorWakeRepo::get_orchestrator_wake(&*fixture.database, &fixture.wake.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wake.state, db::OrchestratorWakeState::Pending);
    assert_eq!(wake.current_attempt, None);
    assert_eq!(wake.attempt_count, 1);
    assert_eq!(wake.available_at, "2099-01-01T00:00:00+00:00");
    fixture.runtime.recover_terminal_wakes(10).await.unwrap();
    let again = OrchestratorWakeRepo::get_orchestrator_wake(&*fixture.database, &wake.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        again.available_at, wake.available_at,
        "recovery preserves the original wait"
    );
    assert_eq!(
        again.version, wake.version,
        "recovery does not reapply the transition"
    );
}

#[tokio::test]
async fn coordinator_availability_manual_probe_is_exact_idempotent_and_does_not_start_a_model() {
    let (fixture, owner) = quota_fixture().await;
    let service = TaskCoordinationService::new(fixture.database.clone(), fixture.event_bus.clone());
    let preview = service
        .coordinator_availability_recovery(&fixture.task_id, &owner)
        .await
        .unwrap()
        .unwrap();
    assert!(
        preview.can_retry_now,
        "an owner can probe before a saved quota wait expires"
    );
    let input = RetryCoordinatorAvailabilityRequest {
        execution_id: preview.execution_id,
        wake_id: preview.wake_id,
        expected_task_version: preview.task_version,
        expected_lifecycle_version: preview.lifecycle_version,
        expected_wake_version: preview.wake_version,
        expected_authorization_version: preview.authorization_version,
        idempotency_key: "manual-quota-retry".to_owned(),
    };
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution")
        .fetch_one(fixture.database.pool())
        .await
        .unwrap();
    service
        .retry_coordinator_availability(&fixture.task_id, &owner, input.clone())
        .await
        .unwrap();
    service
        .retry_coordinator_availability(&fixture.task_id, &owner, input.clone())
        .await
        .unwrap();
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution")
        .fetch_one(fixture.database.pool())
        .await
        .unwrap();
    assert_eq!(
        before, after,
        "the owner action only queues the exact normal wake"
    );
    let wake = OrchestratorWakeRepo::get_orchestrator_wake(&*fixture.database, &fixture.wake.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wake.state, db::OrchestratorWakeState::Pending);
    assert_eq!(wake.attempt_count, 1, "consumed attempts are preserved");
    let preview = service
        .coordinator_availability_recovery(&fixture.task_id, &owner)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !preview.can_retry_now,
        "the exact next attempt is already queued"
    );
    let mut changed = input;
    changed.expected_task_version += 1;
    assert!(service
        .retry_coordinator_availability(&fixture.task_id, &owner, changed)
        .await
        .is_err());
}

#[tokio::test]
async fn coordinator_availability_manual_probe_rejects_revocation_and_uncertain_starts() {
    let (fixture, owner) = quota_fixture().await;
    let service = TaskCoordinationService::new(fixture.database.clone(), fixture.event_bus.clone());
    sqlx::query("UPDATE task_coordination SET revoked_at=? WHERE task_id=?")
        .bind(now_rfc3339())
        .bind(&fixture.task_id)
        .execute(fixture.database.pool())
        .await
        .unwrap();
    assert!(
        !service
            .coordinator_availability_recovery(&fixture.task_id, &owner)
            .await
            .unwrap()
            .unwrap()
            .can_retry_now
    );
    sqlx::query("UPDATE task_coordination SET revoked_at=NULL WHERE task_id=?")
        .bind(&fixture.task_id)
        .execute(fixture.database.pool())
        .await
        .unwrap();
    DomainEventRepo::append_event(
        &*fixture.database,
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.provider_start_uncertain".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: fixture.execution.id.clone(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .unwrap();
    let status = service
        .coordinator_availability_recovery(&fixture.task_id, &owner)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !status.can_retry_now,
        "an uncertain Start is never probed again"
    );
}

#[tokio::test]
async fn coordinator_availability_probe_requires_the_exact_next_attempt_and_current_authority() {
    let (fixture, owner) = quota_fixture().await;
    let service = TaskCoordinationService::new(fixture.database.clone(), fixture.event_bus.clone());
    let preview = service
        .coordinator_availability_recovery(&fixture.task_id, &owner)
        .await
        .unwrap()
        .unwrap();
    service
        .retry_coordinator_availability(
            &fixture.task_id,
            &owner,
            RetryCoordinatorAvailabilityRequest {
                execution_id: preview.execution_id,
                wake_id: preview.wake_id,
                expected_task_version: preview.task_version,
                expected_lifecycle_version: preview.lifecycle_version,
                expected_wake_version: preview.wake_version,
                expected_authorization_version: preview.authorization_version,
                idempotency_key: "exact-quota-probe".to_owned(),
            },
        )
        .await
        .unwrap();
    let lease_owner = "quota-probe-fixture";
    let wake = OrchestratorWakeRepo::claim_orchestrator_wake(
        &*fixture.database,
        db::ClaimOrchestratorWake {
            lease_owner: lease_owner.to_owned(),
            now: now_rfc3339(),
            leased_until: "2099-01-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(wake.id, fixture.wake.id);
    let id = new_uuid_v4();
    let attempt = OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        &*fixture.database,
        db::ReserveOrchestratorWakeExecution {
            wake_id: wake.id.clone(),
            lease_owner: lease_owner.to_owned(),
            execution_id: id.clone(),
            now: now_rfc3339(),
        },
    )
    .await
    .unwrap();
    assert_eq!(attempt.attempt_number, 2);
    let source = db::ExecutionRepo::get_by_id(&*fixture.database, &fixture.execution.id)
        .await
        .unwrap()
        .unwrap();
    let now = now_rfc3339();
    db::ExecutionRepo::create_orchestrator_execution(
        &*fixture.database,
        db::CreateExecution {
            id: id.clone(),
            task_id: fixture.task_id.clone(),
            agent_id: source.agent_id.clone(),
            actor_ref: source.actor_ref(),
            role: source.role.clone(),
            status: db::ExecutionStatus::Running,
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
            error: None,
            executor_config_snapshot_json: source.executor_config_snapshot_json.clone(),
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &wake.id,
        attempt.attempt_number,
        lease_owner,
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.started".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: id.clone(),
            actor_type: "agent".to_owned(),
            actor_id: source.actor_id.clone(),
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now,
        },
    )
    .await
    .unwrap();
    let execution = db::ExecutionRepo::get_by_id(&*fixture.database, &id)
        .await
        .unwrap()
        .unwrap();
    let authorized = crate::task_coordination::coordinator_availability_probe_authorized;
    assert!(
        service
            .coordinator_availability_recovery(&fixture.task_id, &owner)
            .await
            .unwrap()
            .is_none(),
        "a newer running attempt removes the stale recovery action"
    );
    assert!(
        authorized(&fixture.database, &execution).await.unwrap(),
        "only the persisted next attempt receives a probe"
    );
    assert!(
        !authorized(&fixture.database, &source).await.unwrap(),
        "the failed source cannot reuse its authorization"
    );
    sqlx::query("UPDATE task_coordination SET authorization_version=authorization_version+1 WHERE task_id=?")
        .bind(&fixture.task_id).execute(fixture.database.pool()).await.unwrap();
    assert!(
        !authorized(&fixture.database, &execution).await.unwrap(),
        "authority changes invalidate the probe"
    );
}
