use db::{
    create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations, ActorKind, ClaimOrchestratorWake,
    CreateDomainEvent, CreateOrchestratorWake, CreateProject, CreateRoleMembership, CreateTask,
    CreateTaskRole, DomainEventRepo, OrchestratorWakeRepo, ProjectRepo,
    ReserveOrchestratorWakeExecution, RoleMembershipRepo, SqliteDb, TaskCoordinationRepo,
    TaskLifecycleRepo, TaskLifecycleState, TaskRepo, TaskRoleRepo, TransitionTaskLifecycle,
    UserRepo,
};
use sha2::{Digest, Sha256};

async fn admit_coordinator_execution(
    db: &SqliteDb,
    task_id: &str,
    task_role_id: &str,
    actor_kind: ActorKind,
    actor_id: &str,
    execution_id: &str,
    now: &str,
) {
    let role = TaskRoleRepo::get_by_id(db, task_role_id)
        .await
        .expect("coordinator TaskRole loads")
        .expect("coordinator TaskRole exists");
    let event = DomainEventRepo::append_event(
        db,
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "task.created".to_owned(),
            entity_type: "task".to_owned(),
            entity_id: task_id.to_owned(),
            actor_type: "human".to_owned(),
            actor_id: Some(actor_id.to_owned()),
            scope_type: "task".to_owned(),
            scope_id: task_id.to_owned(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: serde_json::json!({"task_id": task_id}).to_string(),
            created_at: now.to_owned(),
        },
    )
    .await
    .expect("coordinator source event appends");
    let wake_id = new_uuid_v4();
    let lease_owner = format!("coordinator-lease-{execution_id}");
    OrchestratorWakeRepo::admit_orchestrator_wake(
        db,
        CreateOrchestratorWake {
            id: wake_id.clone(),
            event_id: event.id,
            event_sequence: event.sequence,
            task_id: task_id.to_owned(),
            task_role_id: role.id,
            coordination_mode: role.coordination_mode,
            actor_kind,
            actor_id: actor_id.to_owned(),
            work_unit_id: None,
            correlation_id: event.correlation_id,
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 1,
            policy_digest: "digest-v1".to_owned(),
            task_role_version: role.version,
            task_role_policy_json: role.policy_json,
            coordination_request_id: None,
            available_at: now.to_owned(),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        },
    )
    .await
    .expect("coordinator wake admits");
    OrchestratorWakeRepo::claim_orchestrator_wake(
        db,
        ClaimOrchestratorWake {
            lease_owner: lease_owner.clone(),
            now: now.to_owned(),
            leased_until: "2099-01-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .expect("coordinator wake claim succeeds")
    .expect("coordinator wake is leased");
    OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        db,
        ReserveOrchestratorWakeExecution {
            wake_id,
            lease_owner,
            execution_id: execution_id.to_owned(),
            now: now.to_owned(),
        },
    )
    .await
    .expect("coordinator attempt reserves");
}

struct Fixture {
    db: SqliteDb,
    task_id: String,
    user_id: String,
    role_id: String,
    execution_id: String,
    team_digest: String,
    envelope_digest: String,
    task_version: i64,
}

async fn fixture() -> Fixture {
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations(&pool).await.expect("migrations run");
    let db = SqliteDb::new(pool);
    let now = now_rfc3339();
    let user_id = new_uuid_v4();
    UserRepo::create_user(
        &db,
        &db::User {
            id: user_id.clone(),
            email: format!("{user_id}@example.invalid"),
            password_hash: "unused".to_owned(),
            display_name: Some("Executor".to_owned()),
            is_admin: false,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("user creates");
    let project_id = new_uuid_v4();
    ProjectRepo::create(
        &db,
        CreateProject {
            id: project_id.clone(),
            name: "Execute binding".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: Some(user_id.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Project creates");
    let task_id = new_uuid_v4();
    TaskRepo::create(
        &db,
        CreateTask {
            repositories: Vec::new(),
            id: task_id.clone(),
            project_id,
            repo_id: None,
            parent_task_id: None,
            subtask_order: None,
            title: "Execute binding".to_owned(),
            description: None,
            lifecycle_state: db::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Task creates");
    let role_id = new_uuid_v4();
    TaskRoleRepo::create_with_configuration(
        &db,
        CreateTaskRole {
            id: role_id.clone(),
            task_id: task_id.clone(),
            role: "planner".to_owned(),
            coordination_mode: Some(db::CoordinationMode::Collaborative),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        r#"{"schema_version":1,"display_label":"Planner","capabilities":["orchestration"],"rework":null}"#,
    )
    .await
    .expect("TaskRole creates");
    let membership_id = new_uuid_v4();
    RoleMembershipRepo::add(
        &db,
        CreateRoleMembership {
            id: membership_id.clone(),
            task_role_id: role_id.clone(),
            actor_kind: ActorKind::Human,
            actor_id: user_id.clone(),
            status: db::RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("membership creates");
    let execution_id = new_uuid_v4();
    admit_coordinator_execution(
        &db,
        &task_id,
        &role_id,
        ActorKind::Human,
        &user_id,
        &execution_id,
        &now,
    )
    .await;
    sqlx::query(
        "INSERT INTO execution (
             id, task_id, agent_id, role, status, summary, created_at, updated_at,
             actor_kind, actor_id
         ) VALUES (?, ?, NULL, 'planner', 'completed', '{}', ?, ?, 'human', ?)",
    )
    .bind(&execution_id)
    .bind(&task_id)
    .bind(&now)
    .bind(&now)
    .bind(&user_id)
    .execute(db.pool())
    .await
    .expect("coordinator Execution inserts");
    // Admission captures the exact TaskRole authority through the DB trigger.
    let task = TaskRepo::get_by_id(&db, &task_id, false)
        .await
        .expect("Task loads")
        .expect("Task exists");
    let team_snapshot = r#"{"memberships":[],"schema_version":1,"task_roles":[]}"#;
    let team_digest = hex::encode(Sha256::digest(team_snapshot.as_bytes()));
    let envelope_json = "{}";
    let envelope_digest = hex::encode(Sha256::digest(envelope_json.as_bytes()));
    sqlx::query(
        "UPDATE task_coordination
         SET mode = 'prepare_and_execute', authorization_version = 3, team_stale = 0,
             coordinator_task_role_id = ?, coordinator_actor_kind = 'human',
             coordinator_actor_id = ?, team_snapshot_json = ?, team_digest = ?,
             envelope_json = ?, envelope_digest = ?, updated_at = ?
         WHERE task_id = ?",
    )
    .bind(&role_id)
    .bind(&user_id)
    .bind(team_snapshot)
    .bind(&team_digest)
    .bind(envelope_json)
    .bind(&envelope_digest)
    .bind(&now)
    .bind(&task_id)
    .execute(db.pool())
    .await
    .expect("current mode-only authorization");
    Fixture {
        db,
        task_id,
        user_id,
        role_id,
        execution_id,
        team_digest,
        envelope_digest,
        task_version: task.version,
    }
}

async fn seed_plan(fixture: &Fixture, suffix: &str) -> (String, String, String) {
    seed_plan_at_authorization(fixture, suffix, 2, "proposal").await
}

async fn seed_plan_at_authorization(
    fixture: &Fixture,
    suffix: &str,
    authorization_version: i64,
    mode: &str,
) -> (String, String, String) {
    let now = now_rfc3339();
    let artifact_id = format!("artifact-{suffix}");
    let request_id = format!("request-{suffix}");
    let plan_digest = hex::encode(Sha256::digest(b"{}"));
    let mut artifact_tx = fixture.db.pool().begin().await.unwrap();
    sqlx::query("INSERT INTO artifact_execution_producer (artifact_id, execution_id, task_id) VALUES (?, ?, ?)")
        .bind(&artifact_id).bind(&fixture.execution_id).bind(&fixture.task_id)
        .execute(&mut *artifact_tx).await.expect("exact plan producer");
    sqlx::query(
        "INSERT INTO artifact (
             id, task_id, kind, storage_kind, content, content_ref,
             metadata_json, digest, created_at
         ) VALUES (?, ?, 'work_unit_plan', 'inline', '{}', NULL, '{}', ?, ?)",
    )
    .bind(&artifact_id)
    .bind(&fixture.task_id)
    .bind(&plan_digest)
    .bind(&now)
    .execute(&mut *artifact_tx)
    .await
    .expect("plan Artifact inserts");
    artifact_tx.commit().await.unwrap();
    sqlx::query(
        "INSERT INTO task_coordination_request (
             id, task_id, authorization_version, mode, brief_json, objective_digest,
             request_digest, idempotency_key, state, execution_id, plan_artifact_id,
             version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, '{}', ?, ?, ?, 'plan_ready', ?, ?, 1, ?, ?)",
    )
    .bind(&request_id)
    .bind(&fixture.task_id)
    .bind(authorization_version)
    .bind(mode)
    .bind(hex::encode(Sha256::digest(b"objective")))
    .bind(hex::encode(Sha256::digest(
        format!("request-{suffix}").as_bytes(),
    )))
    .bind(format!("request-key-{suffix}"))
    .bind(&fixture.execution_id)
    .bind(&artifact_id)
    .bind(&now)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("request inserts");
    sqlx::query(
        "INSERT INTO task_coordination_plan (
             artifact_id, task_id, request_id, authorization_version, plan_digest,
             state, version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 'approved', 1, ?, ?)",
    )
    .bind(&artifact_id)
    .bind(&fixture.task_id)
    .bind(&request_id)
    .bind(authorization_version)
    .bind(&plan_digest)
    .bind(&now)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("plan inserts");
    (artifact_id, request_id, plan_digest)
}

async fn set_ready_to_merge(db: &SqliteDb, task_id: &str) {
    let now = now_rfc3339();
    let task = TaskRepo::get_by_id(db, task_id, false)
        .await
        .expect("Task loads")
        .expect("Task exists");
    let lifecycle = TaskLifecycleRepo::get_task_lifecycle(db, task_id)
        .await
        .expect("lifecycle loads")
        .expect("lifecycle exists");
    let event = |event_type: &str| CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: event_type.to_owned(),
        entity_type: "task".to_owned(),
        entity_id: task_id.to_owned(),
        actor_type: "system".to_owned(),
        actor_id: None,
        scope_type: "task".to_owned(),
        scope_id: task_id.to_owned(),
        correlation_id: new_uuid_v4(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: None,
        payload_json: "{}".to_owned(),
        created_at: now.clone(),
    };
    let active = TaskLifecycleRepo::transition_task_lifecycle(
        db,
        TransitionTaskLifecycle {
            id: new_uuid_v4(),
            task_id: task_id.to_owned(),
            expected_task_version: task.version,
            expected_lifecycle_version: lifecycle.version,
            expected_state: lifecycle.state,
            to_state: TaskLifecycleState::Active,
            cause_kind: "system".to_owned(),
            cause_ref: Some("ready-to-merge-fixture".to_owned()),
            reason_kind: None,
            reason_ref: None,
            gate_evaluation_id: None,
            idempotency_key: "ready-to-merge-fixture-active".to_owned(),
            updated_at: now.clone(),
            event: event("task.lifecycle_transitioned"),
        },
    )
    .await
    .expect("fixture Task becomes active");
    let gate_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO gate (
            id, task_id, gate_kind, scope_kind, scope_id,
            active_policy_revision, created_at
         ) VALUES (?, ?, 'merge_readiness', 'task', ?, NULL, ?)",
    )
    .bind(&gate_id)
    .bind(task_id)
    .bind(task_id)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("fixture merge-readiness Gate inserts");
    sqlx::query(
        "INSERT INTO gate_policy_revision (
            gate_id, revision, schema_version, policy_json, policy_digest, created_at
         ) VALUES (?, 1, 1, '{}', ?, ?)",
    )
    .bind(&gate_id)
    .bind("d".repeat(64))
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("fixture merge-readiness policy inserts");
    sqlx::query("UPDATE gate SET active_policy_revision = 1 WHERE id = ?")
        .bind(&gate_id)
        .execute(db.pool())
        .await
        .expect("fixture merge-readiness policy activates");
    let evaluation_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO gate_evaluation (
            id, gate_id, task_id, policy_revision, outcome, input_digest,
            result_json, evaluated_at
         ) VALUES (?, ?, ?, 1, 'satisfied', ?, '{}', ?)",
    )
    .bind(&evaluation_id)
    .bind(&gate_id)
    .bind(task_id)
    .bind("e".repeat(64))
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("fixture satisfied merge-readiness evaluation inserts");
    let task = TaskRepo::get_by_id(db, task_id, false)
        .await
        .expect("Task reloads")
        .expect("Task exists");
    TaskLifecycleRepo::transition_task_lifecycle(
        db,
        TransitionTaskLifecycle {
            id: new_uuid_v4(),
            task_id: task_id.to_owned(),
            expected_task_version: task.version,
            expected_lifecycle_version: active.lifecycle.version,
            expected_state: TaskLifecycleState::Active,
            to_state: TaskLifecycleState::ReadyToMerge,
            cause_kind: "gate_evaluation".to_owned(),
            cause_ref: Some(evaluation_id.clone()),
            reason_kind: Some("merge_readiness".to_owned()),
            reason_ref: Some(evaluation_id.clone()),
            gate_evaluation_id: Some(evaluation_id),
            idempotency_key: "ready-to-merge-fixture-ready".to_owned(),
            updated_at: now.clone(),
            event: event("task.lifecycle_transitioned"),
        },
    )
    .await
    .expect("fixture Task reaches ready_to_merge");
}

fn binding_input(
    fixture: &Fixture,
    artifact_id: &str,
    request_id: &str,
    digest: &str,
    key: &str,
) -> db::PlanAuthorizationBindingInput {
    db::PlanAuthorizationBindingInput {
        id: new_uuid_v4(),
        task_id: fixture.task_id.clone(),
        plan_artifact_id: artifact_id.to_owned(),
        plan_request_id: request_id.to_owned(),
        plan_digest: digest.to_owned(),
        plan_authorization_version: 2,
        plan_version: 1,
        task_version: fixture.task_version,
        authorization_version: 3,
        team_digest: fixture.team_digest.clone(),
        envelope_digest: fixture.envelope_digest.clone(),
        coordinator_task_role_id: fixture.role_id.clone(),
        coordinator_actor: db::ActorRef::Human(fixture.user_id.clone()),
        request_execution_id: fixture.execution_id.clone(),
        bound_by: fixture.user_id.clone(),
        idempotency_key: key.to_owned(),
        request_digest: hex::encode(Sha256::digest(key.as_bytes())),
        created_at: now_rfc3339(),
    }
}

#[tokio::test]
async fn plan_authorization_binding_is_immutable_and_enables_exact_materialization() {
    let fixture = fixture().await;
    let (artifact_id, request_id, digest) = seed_plan(&fixture, "immutable").await;
    let repository_set = db::TaskRepositorySetRepo::get_current(&fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    let input = db::MaterializeTaskCoordinationPlanInput {
        receipt_id: new_uuid_v4(),
        task_id: fixture.task_id.clone(),
        request_id: request_id.clone(),
        plan_artifact_id: artifact_id.clone(),
        plan_digest: digest.clone(),
        authorization_version: 3,
        expected_team_digest: fixture.team_digest.clone(),
        expected_plan_version: 1,
        task_version_before: fixture.task_version,
        expected_request_version: 1,
        expected_repository_set_revision: repository_set.revision,
        expected_repository_set_digest: repository_set.digest,
        repository_set_revision_change: None,
        coordinator_replan_decision: None,
        standalone_execution: true,
        authorization_binding: Some(binding_input(
            &fixture,
            &artifact_id,
            &request_id,
            &digest,
            "binding-immutable",
        )),
        work_units: Vec::new(),
        receipt_digest: hex::encode(Sha256::digest(b"receipt")),
        created_by: fixture.user_id.clone(),
        created_at: now_rfc3339(),
        events: Vec::new(),
    };
    let receipt = TaskCoordinationRepo::materialize_task_coordination_plan(&fixture.db, input)
        .await
        .expect("exact binding materializes");
    assert_eq!(receipt.authorization_version, 3);
    let plan: (i64, String) = sqlx::query_as(
        "SELECT authorization_version, state FROM task_coordination_plan WHERE artifact_id = ?",
    )
    .bind(&artifact_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(plan, (2, "materialized".to_owned()));
    let binding = TaskCoordinationRepo::get_task_coordination_plan_authorization_binding(
        &fixture.db,
        &artifact_id,
        3,
    )
    .await
    .unwrap()
    .expect("binding row");
    assert_eq!(binding.plan_authorization_version, 2);
    assert_eq!(binding.request_execution_id, fixture.execution_id);
    let update = sqlx::query(
        "UPDATE task_coordination_plan_authorization_binding
         SET bound_by = ? WHERE id = ?",
    )
    .bind(&fixture.user_id)
    .bind(&binding.id)
    .execute(fixture.db.pool())
    .await
    .expect_err("bindings are immutable");
    assert!(update.to_string().contains("immutable"));
    let task = TaskRepo::get_by_id(&fixture.db, &fixture.task_id, false)
        .await
        .unwrap()
        .unwrap();
    ProjectRepo::delete(&fixture.db, &task.project_id, Some(&fixture.user_id))
        .await
        .expect("Project teardown removes the binding before its immutable parents");
    assert!(
        TaskCoordinationRepo::get_task_coordination_plan_authorization_binding(
            &fixture.db,
            &artifact_id,
            3,
        )
        .await
        .unwrap()
        .is_none()
    );
}

#[tokio::test]
async fn plan_authorization_binding_race_with_a_newer_authorization_fails_closed() {
    let fixture = fixture().await;
    let (artifact_id, request_id, digest) = seed_plan(&fixture, "race").await;
    let repository_set = db::TaskRepositorySetRepo::get_current(&fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    let mut binding = binding_input(&fixture, &artifact_id, &request_id, &digest, "binding-race");
    binding.plan_request_id = request_id.clone();
    sqlx::query(
        "UPDATE task_coordination
         SET mode = 'proposal', authorization_version = 4, updated_at = ?
         WHERE task_id = ?",
    )
    .bind(now_rfc3339())
    .bind(&fixture.task_id)
    .execute(fixture.db.pool())
    .await
    .unwrap();
    let error = TaskCoordinationRepo::materialize_task_coordination_plan(
        &fixture.db,
        db::MaterializeTaskCoordinationPlanInput {
            receipt_id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            request_id,
            plan_artifact_id: artifact_id,
            plan_digest: digest,
            authorization_version: 3,
            expected_team_digest: fixture.team_digest,
            expected_plan_version: 1,
            task_version_before: fixture.task_version,
            expected_request_version: 1,
            expected_repository_set_revision: repository_set.revision,
            expected_repository_set_digest: repository_set.digest,
            repository_set_revision_change: None,
            coordinator_replan_decision: None,
            standalone_execution: true,
            authorization_binding: Some(binding),
            work_units: Vec::new(),
            receipt_digest: hex::encode(Sha256::digest(b"stale-receipt")),
            created_by: fixture.user_id,
            created_at: now_rfc3339(),
            events: Vec::new(),
        },
    )
    .await
    .expect_err("a newer authorization rejects the stale materialization");
    assert!(matches!(error, db::DbError::VersionConflict));
}

#[tokio::test]
async fn materialization_rejects_ready_to_merge_without_work_units_or_receipts() {
    let fixture = fixture().await;
    let (artifact_id, request_id, digest) =
        seed_plan_at_authorization(&fixture, "ready-to-merge", 3, "prepare_and_execute").await;
    set_ready_to_merge(&fixture.db, &fixture.task_id).await;
    let task = TaskRepo::get_by_id(&fixture.db, &fixture.task_id, false)
        .await
        .expect("Task loads")
        .expect("Task exists");
    let repository_set = db::TaskRepositorySetRepo::get_current(&fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    let error = TaskCoordinationRepo::materialize_task_coordination_plan(
        &fixture.db,
        db::MaterializeTaskCoordinationPlanInput {
            receipt_id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            request_id,
            plan_artifact_id: artifact_id.clone(),
            plan_digest: digest,
            authorization_version: 3,
            expected_team_digest: fixture.team_digest,
            expected_plan_version: 1,
            task_version_before: task.version,
            expected_request_version: 1,
            expected_repository_set_revision: repository_set.revision,
            expected_repository_set_digest: repository_set.digest,
            repository_set_revision_change: None,
            coordinator_replan_decision: None,
            standalone_execution: true,
            authorization_binding: None,
            work_units: Vec::new(),
            receipt_digest: hex::encode(Sha256::digest(b"ready-to-merge-receipt")),
            created_by: fixture.user_id,
            created_at: now_rfc3339(),
            events: Vec::new(),
        },
    )
    .await
    .expect_err("ready_to_merge cannot materialize new plan work");
    assert!(!error.to_string().is_empty());
    let plan_state: String =
        sqlx::query_scalar("SELECT state FROM task_coordination_plan WHERE artifact_id = ?")
            .bind(&artifact_id)
            .fetch_one(fixture.db.pool())
            .await
            .unwrap();
    assert_eq!(plan_state, "approved");
    let work_units: i64 = sqlx::query_scalar("SELECT count(*) FROM work_unit WHERE task_id = ?")
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    assert_eq!(work_units, 0);
    let materializations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM task_coordination_materialization WHERE task_id = ?",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(materializations, 0);
    let bindings: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM task_coordination_plan_authorization_binding WHERE task_id = ?",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(bindings, 0);
}
