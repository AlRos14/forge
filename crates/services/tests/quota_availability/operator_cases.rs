//! Explicit owner recovery is one scoped attempt, never a budget/session reset.
use super::*;
use api_types::RetryExecutionAvailabilityRequest;

async fn owner(fixture: &Fixture) -> String {
    sqlx::query_scalar("SELECT project.owner_id FROM task JOIN project ON project.id=task.project_id WHERE task.id=?")
        .bind(&fixture.task_id).fetch_one(fixture.db.pool()).await.unwrap()
}

fn request(
    view: &api_types::ExecutionAvailabilityRetryResponse,
    key: &str,
) -> RetryExecutionAvailabilityRequest {
    RetryExecutionAvailabilityRequest {
        expected_task_version: view.task_version,
        expected_lifecycle_version: view.lifecycle_version,
        expected_work_unit_version: view.work_unit_version.unwrap(),
        idempotency_key: key.to_owned(),
    }
}

async fn intent_count(fixture: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM domain_event WHERE scope_id=? AND event_type='execution.availability_recheck_authorized'")
        .bind(&fixture.task_id).fetch_one(fixture.db.pool()).await.unwrap()
}

#[tokio::test]
async fn owner_retry_before_deadline_is_exact_idempotent_and_preserves_history() {
    let fixture = fixture_with_executor(Some(&rfc3339_after(3600)), "codex").await;
    let owner = owner(&fixture).await;
    let parent = ExecutionRepo::get_by_id(&*fixture.db, &fixture.origin_execution_id)
        .await
        .unwrap()
        .unwrap();
    let budget: (i64, i64) =
        sqlx::query_as("SELECT turn_count,max_turns FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .unwrap();
    let view = fixture
        .task_service
        .execution_availability_retry(&parent.id, &owner)
        .await
        .unwrap();
    assert!(view.can_retry_now && view.is_current_failure);
    assert!(view.retry_at.is_some());

    let mut stale = request(&view, "stale");
    stale.expected_work_unit_version += 1;
    assert!(fixture
        .task_service
        .retry_execution_availability(&parent.id, &owner, stale)
        .await
        .is_err());
    assert!(fixture
        .task_service
        .retry_execution_availability(&parent.id, "unknown-user", request(&view, "unauthorized"))
        .await
        .is_err());
    assert_eq!(intent_count(&fixture).await, 0);
    assert_eq!(child_execution_count(&fixture).await, 0);

    let input = request(&view, "owner-early-retry");
    let result = fixture
        .task_service
        .retry_execution_availability(&parent.id, &owner, input.clone())
        .await
        .unwrap();
    assert!(!result.idempotent_replay);
    assert_eq!(
        result.execution.parent_execution_id.as_deref(),
        Some(parent.id.as_str())
    );
    assert_eq!(result.execution.work_unit_id, parent.work_unit_id);
    assert_eq!(result.execution.work_unit_version, parent.work_unit_version);
    assert_eq!(result.execution.actor_ref(), parent.actor_ref());
    assert_eq!(result.execution.role, parent.role);
    assert_eq!(result.execution.workspace_id, parent.workspace_id);
    assert_ne!(
        result.execution.harness_session_id,
        parent.harness_session_id
    );
    let replay = fixture
        .task_service
        .retry_execution_availability(&parent.id, &owner, input.clone())
        .await
        .unwrap();
    assert!(replay.idempotent_replay);
    assert_eq!(replay.execution.id, result.execution.id);
    assert_eq!(intent_count(&fixture).await, 1);
    assert_eq!(child_execution_count(&fixture).await, 1);
    let mut changed = input;
    changed.expected_task_version += 1;
    assert!(matches!(
        fixture
            .task_service
            .retry_execution_availability(&parent.id, &owner, changed)
            .await,
        Err(services::ServiceError::Db(db::DbError::IdempotencyConflict))
    ));
    let after = ExecutionRepo::get_by_id(&*fixture.db, &parent.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status, ExecutionStatus::Failed);
    assert_eq!(after.harness_session_id, parent.harness_session_id);
    assert_eq!(
        after.executor_config_snapshot_json,
        parent.executor_config_snapshot_json
    );
    let after_budget: (i64, i64) =
        sqlx::query_as("SELECT turn_count,max_turns FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .unwrap();
    assert_eq!(after_budget, budget);
    let historical = fixture
        .task_service
        .execution_availability_retry(&parent.id, &owner)
        .await
        .unwrap();
    assert!(!historical.can_retry_now && !historical.is_current_failure);
}

#[tokio::test]
async fn manual_retry_never_authorizes_an_uncertain_provider_start() {
    let fixture = fixture_with_executor(Some(&rfc3339_after(3600)), "codex").await;
    let owner = owner(&fixture).await;
    let view = fixture
        .task_service
        .execution_availability_retry(&fixture.origin_execution_id, &owner)
        .await
        .unwrap();
    DomainEventRepo::append_event(
        &*fixture.db,
        event(
            "execution.provider_start_uncertain",
            "execution",
            &fixture.origin_execution_id,
            &fixture.task_id,
            &ActorRef::Agent(fixture.origin_agent_id.clone()),
        ),
    )
    .await
    .unwrap();
    let blocked = fixture
        .task_service
        .execution_availability_retry(&fixture.origin_execution_id, &owner)
        .await
        .unwrap();
    assert!(!blocked.can_retry_now);
    assert!(blocked.reason.unwrap().contains("uncertain"));
    assert!(fixture
        .task_service
        .retry_execution_availability(
            &fixture.origin_execution_id,
            &owner,
            request(&view, "uncertain")
        )
        .await
        .is_err());
    assert_eq!(intent_count(&fixture).await, 0);
    assert_eq!(child_execution_count(&fixture).await, 0);
}

#[tokio::test]
async fn availability_replay_rechecks_current_admin_authority() {
    let fixture = fixture(Some(&rfc3339_after(3600))).await;
    let admin = new_uuid_v4();
    let now = now_rfc3339();
    UserRepo::create_user(
        &*fixture.db,
        &User {
            id: admin.clone(),
            email: format!("{admin}@example.invalid"),
            password_hash: "test-hash".to_owned(),
            display_name: None,
            is_admin: true,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .unwrap();
    let view = fixture
        .task_service
        .execution_availability_retry(&fixture.origin_execution_id, &admin)
        .await
        .unwrap();
    assert!(view.can_retry_now);
    let input = request(&view, "admin-retry");
    fixture
        .task_service
        .retry_execution_availability(&fixture.origin_execution_id, &admin, input.clone())
        .await
        .unwrap();
    sqlx::query("UPDATE user SET is_admin=0 WHERE id=?")
        .bind(&admin)
        .execute(fixture.db.pool())
        .await
        .unwrap();
    assert!(matches!(
        fixture
            .task_service
            .retry_execution_availability(&fixture.origin_execution_id, &admin, input)
            .await,
        Err(services::ServiceError::AuthorizationDenied { .. })
    ));
    assert_eq!(intent_count(&fixture).await, 1);
    assert_eq!(child_execution_count(&fixture).await, 1);
}

#[tokio::test]
async fn concurrent_owner_keys_admit_only_one_availability_child() {
    let fixture = fixture_with_executor(Some(&rfc3339_after(3600)), "codex").await;
    let owner = owner(&fixture).await;
    let view = fixture
        .task_service
        .execution_availability_retry(&fixture.origin_execution_id, &owner)
        .await
        .unwrap();
    let first = fixture.task_service.retry_execution_availability(
        &fixture.origin_execution_id,
        &owner,
        request(&view, "concurrent-first"),
    );
    let second = fixture.task_service.retry_execution_availability(
        &fixture.origin_execution_id,
        &owner,
        request(&view, "concurrent-second"),
    );
    let (first, second) = tokio::join!(first, second);
    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
    assert_eq!(child_execution_count(&fixture).await, 1);
}
