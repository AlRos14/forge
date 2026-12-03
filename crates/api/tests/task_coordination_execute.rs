mod common;

use std::sync::Arc;

use api_types::{MaterializeTaskCoordinationPlanResponse, TaskCoordinationMode, TaskResponse};
use axum::http::{Method, StatusCode};
use common::{json_request, test_app, TestDir};
use db::{
    new_uuid_v4, now_rfc3339, ActorKind, AgentRepo, AgentStatus, ClaimOrchestratorWake,
    CoordinationMode, CreateAgentIdentity, CreateAgentProfile, CreateDomainEvent,
    CreateOrchestratorWake, CreateRoleMembership, CreateTaskRole, DomainEventRepo,
    OrchestratorWakeRepo, ReserveOrchestratorWakeExecution, RoleMembershipRepo,
    TaskCoordinationMode as DbCoordinationMode, TaskCoordinationRepo, TaskRoleRepo,
};
use serde_json::json;
use services::TaskCoordinationService;
use sha2::Digest;

async fn admit_coordinator_execution(
    db: &db::SqliteDb,
    task_id: &str,
    task_role_id: &str,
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
            actor_kind: ActorKind::Agent,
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

#[tokio::test]
async fn execute_plan_route_approves_and_replays_one_exact_receipt() {
    let workspaces = TestDir::new("execute-plan-api-workspaces");
    let harness = test_app(workspaces.path(), "execute-plan-api").await;
    let project: api_types::ProjectResponse = json_request(
        &harness.app,
        Method::POST,
        "/api/v1/projects",
        json!({"name": "Execute plan API"}),
        StatusCode::OK,
    )
    .await;
    let task: TaskResponse = json_request(
        &harness.app,
        Method::POST,
        &format!("/api/v1/projects/{}/tasks", project.id),
        json!({"title": "Execute the approved plan"}),
        StatusCode::OK,
    )
    .await;
    let now = now_rfc3339();
    let user_id = "test-user-id".to_owned();
    let agent_id = format!("execute-plan-agent-{}", task.id);
    AgentRepo::create_identity_with_profile(
        &*harness.state.db,
        CreateAgentIdentity {
            id: agent_id.clone(),
            name: "Coordinator".to_owned(),
            description: None,
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id: Some(user_id.clone()),
            visibility: "account".to_owned(),
            account_permission_ceiling: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        CreateAgentProfile {
            id: format!("{agent_id}-profile"),
            identity_id: agent_id.clone(),
            backend_kind: "cli".to_owned(),
            executor_type: "codex".to_owned(),
            provider: Some("test".to_owned()),
            model: Some("test".to_owned()),
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: "{}".to_owned(),
            tool_policy_json: "{}".to_owned(),
            config_json: "{}".to_owned(),
            credential_ref: None,
            daemon_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();
    let role_id = new_uuid_v4();
    TaskRoleRepo::create_with_configuration(
        &*harness.state.db,
        CreateTaskRole {
            id: role_id.clone(),
            task_id: task.id.clone(),
            role: "planner".to_owned(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        r#"{"schema_version":1,"display_label":"Planner","capabilities":["orchestration"],"rework":null}"#,
    )
    .await
    .unwrap();
    let membership_id = new_uuid_v4();
    RoleMembershipRepo::add(
        &*harness.state.db,
        CreateRoleMembership {
            id: membership_id.clone(),
            task_role_id: role_id.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.clone(),
            status: db::RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();
    let service = TaskCoordinationService::new(
        Arc::clone(&harness.state.db),
        Arc::clone(&harness.state.event_bus),
    );
    let task_version_current = db::TaskRepo::get_by_id(&*harness.state.db, &task.id, false)
        .await
        .unwrap()
        .unwrap()
        .version;
    let authorized = service
        .authorize(
            &task.id,
            &user_id,
            services::AuthorizationInput {
                expected_task_version: task_version_current,
                expected_coordination_version: 1,
                mode: DbCoordinationMode::Proposal,
                coordinator_task_role_id: Some(role_id.clone()),
                coordinator_actor: Some(db::ActorRef::Agent(agent_id.clone())),
                envelope: None,
                idempotency_key: "execute-plan-api-authorize".to_owned(),
            },
        )
        .await
        .unwrap();
    let task_version = authorized.task.version;
    let original_authorization_version = authorized.coordination.authorization_version;
    let team_digest = authorized.coordination.team_digest.clone();
    let envelope_digest = authorized.coordination.envelope_digest.clone();

    let execution_id = new_uuid_v4();
    admit_coordinator_execution(
        &harness.state.db,
        &task.id,
        &role_id,
        &agent_id,
        &execution_id,
        &now,
    )
    .await;
    sqlx::query(
        "INSERT INTO execution (
             id, task_id, agent_id, role, status, summary, created_at, updated_at,
             actor_kind, actor_id
         ) VALUES (?, ?, ?, 'planner', 'completed', '{}', ?, ?, 'agent', ?)",
    )
    .bind(&execution_id)
    .bind(&task.id)
    .bind(&agent_id)
    .bind(&now)
    .bind(&now)
    .bind(&agent_id)
    .execute(harness.state.db.pool())
    .await
    .unwrap();
    // The Execution insert captures its authority snapshot automatically.

    let artifact_id = new_uuid_v4();
    let request_id = new_uuid_v4();
    let brief_json = json!({
        "objective": "Execute the exact plan",
        "constraints": null,
        "acceptance_criteria": [],
        "context": null
    })
    .to_string();
    let objective_digest = hex::encode(sha2::Sha256::digest(brief_json.as_bytes()));
    let plan_content = json!({
        "schema_version": 1,
        "request_id": request_id,
        "task_id": task.id,
        "task_version": task_version,
        "authorization_version": original_authorization_version,
        "team_digest": team_digest,
        "envelope_digest": envelope_digest,
        "objective_digest": objective_digest,
        "work_units": [{
            "key": "work",
            "title": "Execute work",
            "scope": "Execute the exact approved scope",
            "role": "planner",
            "assigned_actor": null,
            "parent_key": null,
            "depends_on": [],
            "requires_integration": false,
            "execution_instructions": "Original API instructions",
            "review_subject_key": null,
            "acceptance": ["Exact result"],
            "artifact_inputs": []
        }]
    })
    .to_string();
    let plan_digest = hex::encode(sha2::Sha256::digest(plan_content.as_bytes()));
    let mut artifact_tx = harness.state.db.pool().begin().await.unwrap();
    sqlx::query(
        "INSERT INTO artifact_execution_producer (artifact_id, execution_id, task_id)
         VALUES (?, ?, ?)",
    )
    .bind(&artifact_id)
    .bind(&execution_id)
    .bind(&task.id)
    .execute(&mut *artifact_tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO artifact (
             id, task_id, kind, storage_kind, content, content_ref,
             metadata_json, digest, created_at
         ) VALUES (?, ?, 'work_unit_plan', 'inline', ?, NULL, '{}', ?, ?)",
    )
    .bind(&artifact_id)
    .bind(&task.id)
    .bind(&plan_content)
    .bind(&plan_digest)
    .bind(&now)
    .execute(&mut *artifact_tx)
    .await
    .unwrap();
    artifact_tx.commit().await.unwrap();
    sqlx::query(
        "INSERT INTO execution_artifact_output (
             execution_id, artifact_id, task_id, kind, digest, created_at
         ) VALUES (?, ?, ?, 'work_unit_plan', ?, ?)",
    )
    .bind(&execution_id)
    .bind(&artifact_id)
    .bind(&task.id)
    .bind(&plan_digest)
    .bind(&now)
    .execute(harness.state.db.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO task_coordination_request (
             id, task_id, authorization_version, mode, brief_json, objective_digest,
             request_digest, idempotency_key, state, execution_id, plan_artifact_id,
             version, created_at, updated_at
         ) VALUES (?, ?, ?, 'proposal', ?, ?, ?, 'execute-api-request', 'awaiting_approval',
                   ?, ?, 1, ?, ?)",
    )
    .bind(&request_id)
    .bind(&task.id)
    .bind(original_authorization_version)
    .bind(&brief_json)
    .bind(&objective_digest)
    .bind(hex::encode(sha2::Sha256::digest(b"api-request")))
    .bind(&execution_id)
    .bind(&artifact_id)
    .bind(&now)
    .bind(&now)
    .execute(harness.state.db.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO task_coordination_plan (
             artifact_id, task_id, request_id, authorization_version, plan_digest,
             state, version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 'proposed', 1, ?, ?)",
    )
    .bind(&artifact_id)
    .bind(&task.id)
    .bind(&request_id)
    .bind(original_authorization_version)
    .bind(&plan_digest)
    .bind(&now)
    .bind(&now)
    .execute(harness.state.db.pool())
    .await
    .unwrap();

    let prepare = service
        .authorize(
            &task.id,
            &user_id,
            services::AuthorizationInput {
                expected_task_version: task_version,
                expected_coordination_version: original_authorization_version,
                mode: DbCoordinationMode::PrepareAndExecute,
                coordinator_task_role_id: Some(role_id),
                coordinator_actor: Some(db::ActorRef::Agent(agent_id)),
                envelope: None,
                idempotency_key: "execute-plan-api-prepare".to_owned(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        prepare.coordination.mode,
        DbCoordinationMode::PrepareAndExecute
    );
    let body = json!({
        "expected_task_version": task_version,
        "expected_coordination_version": prepare.coordination.authorization_version,
        "expected_plan_digest": plan_digest,
        "expected_plan_version": 1,
        "expected_request_version": 1,
        "idempotency_key": "execute-plan-api"
    });
    let uri = format!(
        "/api/v1/tasks/{}/coordination/plans/{}/execute",
        task.id, artifact_id
    );
    let first: MaterializeTaskCoordinationPlanResponse = json_request(
        &harness.app,
        Method::POST,
        &uri,
        body.clone(),
        StatusCode::OK,
    )
    .await;
    assert!(!first.replayed);
    assert_eq!(first.plan.mode, TaskCoordinationMode::Proposal);
    assert_eq!(
        first.plan.authorization_version,
        original_authorization_version
    );
    assert_eq!(first.materialization.work_unit_ids.len(), 1);
    let replay: MaterializeTaskCoordinationPlanResponse =
        json_request(&harness.app, Method::POST, &uri, body, StatusCode::OK).await;
    assert!(replay.replayed);
    assert_eq!(replay.materialization.id, first.materialization.id);
    let binding_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM task_coordination_plan_authorization_binding
         WHERE plan_artifact_id = ?",
    )
    .bind(&artifact_id)
    .fetch_one(harness.state.db.pool())
    .await
    .unwrap();
    assert_eq!(binding_count, 1);
    assert_eq!(
        TaskCoordinationRepo::get_task_coordination_plan_authorization_binding(
            &*harness.state.db,
            &artifact_id,
            prepare.coordination.authorization_version,
        )
        .await
        .unwrap()
        .unwrap()
        .plan_authorization_version,
        original_authorization_version
    );
}
