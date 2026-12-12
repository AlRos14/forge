use super::*;
use crate::{WorkUnitService, WorkspaceExecutionLockManager};
use db::{
    new_uuid_v4, now_rfc3339, ActorKind, CreateDomainEvent, CreateProjectMember,
    CreateRoleMembership, CreateTaskRole, CreateWorkUnitIntegration, CreateWorkUnitWorkspace,
    CreateWorkspace, CreateWorkspaceGroup, ProjectMemberRepo, RoleMembershipRepo,
    TaskLifecycleState, TaskRoleRepo, UserRepo, WorkUnitAutoIntegrationSourceKind, WorkUnitRepo,
    WorkUnitStatus, WorkUnitWorkspaceRepo, WorkspaceRepo, WorkspaceStatus,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

struct AutoFixture {
    db: Arc<db::SqliteDb>,
    service: WorkUnitService,
    task_id: String,
    repo_id: String,
    owner_id: String,
    role_id: String,
    agent_id: String,
    unit_id: String,
    execution_id: String,
    source_workspace_id: String,
    plan_artifact_id: String,
    materialization_id: String,
    plan_digest: String,
    receipt_digest: String,
    _repo_dir: tempfile::TempDir,
}

fn digest(value: &[u8]) -> String {
    hex::encode(Sha256::digest(value))
}

async fn set_dispatch_state(
    db: &db::SqliteDb,
    task_id: &str,
    state: &str,
    version: i64,
    user_id: &str,
    now: &str,
) {
    let operation = match state {
        "paused" => "pause",
        "cancelled" => "cancel",
        "running" if version == 2 => "launch",
        _ => "resume",
    };
    sqlx::query(
        "INSERT INTO task_dispatch_receipt (
             id, task_id, operation, idempotency_key, request_digest,
             intent_version, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(task_id)
    .bind(operation)
    .bind(format!("auto-dispatch-{task_id}-{version}"))
    .bind(digest(format!("dispatch-{task_id}-{version}").as_bytes()))
    .bind(version)
    .bind(now)
    .execute(db.pool())
    .await
    .expect("dispatch receipt");
    sqlx::query(
        "UPDATE task_dispatch
         SET state = ?, version = ?, requested_by_kind = 'human',
             requested_by_id = ?, updated_at = ?
         WHERE task_id = ?",
    )
    .bind(state)
    .bind(version)
    .bind(user_id)
    .bind(now)
    .bind(task_id)
    .execute(db.pool())
    .await
    .expect("dispatch state");
}

fn integration_input_for(
    fixture: &AutoFixture,
    idempotency_key: &str,
    now: &str,
) -> CreateWorkUnitIntegration {
    CreateWorkUnitIntegration {
        id: new_uuid_v4(),
        task_id: fixture.task_id.clone(),
        work_unit_id: fixture.unit_id.clone(),
        execution_id: fixture.execution_id.clone(),
        source_workspace_id: fixture.source_workspace_id.clone(),
        source_branch: "source".to_owned(),
        source_sha: "result-sha".to_owned(),
        target_workspace_id: new_uuid_v4(),
        target_branch: "target".to_owned(),
        target_before_sha: "base-sha".to_owned(),
        operation_idempotency_key: idempotency_key.to_owned(),
        started_at: now.to_owned(),
        created_at: now.to_owned(),
    }
}

async fn insert_quality_source(
    fixture: &AutoFixture,
    quality_id: &str,
    source_id: &str,
    now: &str,
) {
    let route_id = format!("auto-quality-route-{quality_id}");
    sqlx::query(
        "INSERT INTO task_quality_route (
             task_id, route_id, route_kind, route_ref, request_count, budget_used,
             max_requests, created_at, updated_at
         ) VALUES (?, ?, 'source', ?, 1, 1, 16, ?, ?)",
    )
    .bind(&fixture.task_id)
    .bind(&route_id)
    .bind(&fixture.owner_id)
    .bind(now)
    .bind(now)
    .execute(fixture.db.pool())
    .await
    .expect("quality route");
    sqlx::query(
        "INSERT INTO task_quality_request (
             id, task_id, source_kind, source_id, category, target_kind,
             target_task_role_id, target_actor_kind, target_actor_id, summary,
             findings_json, resolution_condition, state, handoff_id, work_unit_id,
             budget_round, source_digest, request_digest, idempotency_key,
             created_by_kind, created_by_id, version, created_at, updated_at,
             route_id, route_round, route_limit
         ) VALUES (?, ?, 'human', ?, 'delivery_correction', 'implementation',
                   ?, 'human', ?, 'Correct', '[]', 'Reviewed', 'resolved', NULL, ?,
                   1, ?, ?, ?, 'human', ?, 3, ?, ?,
                   ?, 1, 16)",
    )
    .bind(quality_id)
    .bind(&fixture.task_id)
    .bind(source_id)
    .bind(&fixture.role_id)
    .bind(&fixture.owner_id)
    .bind(&fixture.unit_id)
    .bind(digest(format!("quality-source-{quality_id}").as_bytes()))
    .bind(digest(format!("quality-request-{quality_id}").as_bytes()))
    .bind(format!("auto-quality-{quality_id}"))
    .bind(&fixture.owner_id)
    .bind(now)
    .bind(now)
    .bind(&route_id)
    .execute(fixture.db.pool())
    .await
    .expect("quality source");
}

fn integration_event_for(fixture: &AutoFixture, now: &str) -> CreateDomainEvent {
    CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "work_unit.integration_started".to_owned(),
        entity_type: "work_unit_integration".to_owned(),
        entity_id: new_uuid_v4(),
        actor_type: "human".to_owned(),
        actor_id: Some(fixture.owner_id.clone()),
        scope_type: "task".to_owned(),
        scope_id: fixture.task_id.clone(),
        correlation_id: new_uuid_v4(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: None,
        payload_json: "{}".to_owned(),
        created_at: now.to_owned(),
    }
}

async fn seed_auto_fixture(include_plan: bool) -> AutoFixture {
    seed_auto_fixture_inner(include_plan, true).await
}

async fn seed_auto_fixture_with_plan_authorization(plan_authorization_version: i64) -> AutoFixture {
    seed_auto_fixture_full(true, true, plan_authorization_version).await
}

async fn complete_auto_fixture(fixture: &AutoFixture) {
    fixture
        .service
        .transition_system(&fixture.unit_id, 1, WorkUnitStatus::Completed, None)
        .await
        .expect("completed repository WorkUnit");
}

async fn seed_auto_fixture_inner(include_plan: bool, complete_work_unit: bool) -> AutoFixture {
    seed_auto_fixture_full(include_plan, complete_work_unit, 4).await
}

async fn seed_auto_fixture_full(
    include_plan: bool,
    complete_work_unit: bool,
    plan_authorization_version: i64,
) -> AutoFixture {
    let db = Arc::new(helpers::sqlite_db().await);
    let (project_id, repo_id, repo_dir) = helpers::seed_project_repo(&db).await;
    let task =
        helpers::seed_task_with_status(&db, &project_id, &repo_id, TaskLifecycleState::Ready).await;
    let now = now_rfc3339();
    let owner_id = new_uuid_v4();
    UserRepo::create_user(
        &*db,
        &db::User {
            id: owner_id.clone(),
            email: format!("{owner_id}@example.invalid"),
            password_hash: "unused".to_owned(),
            display_name: Some("Owner".to_owned()),
            is_admin: false,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("owner");
    ProjectMemberRepo::add_member(
        &*db,
        CreateProjectMember {
            id: new_uuid_v4(),
            project_id: project_id.clone(),
            user_id: owner_id.clone(),
            role: "owner".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("owner membership");
    let agent_id = new_uuid_v4();
    db::AgentRepo::create_identity_with_profile(
        &*db,
        db::CreateAgentIdentity {
            id: agent_id.clone(),
            name: "Result worker".to_owned(),
            description: None,
            max_concurrent_tasks: 4,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: db::AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id: Some(owner_id.clone()),
            visibility: "account".to_owned(),
            account_permission_ceiling: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        db::CreateAgentProfile {
            id: new_uuid_v4(),
            identity_id: agent_id.clone(),
            backend_kind: "cli".to_owned(),
            executor_type: "codex".to_owned(),
            provider: None,
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: "[]".to_owned(),
            tool_policy_json: "{}".to_owned(),
            config_json: "{}".to_owned(),
            credential_ref: None,
            daemon_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("result Agent");
    let role_id = new_uuid_v4();
    TaskRoleRepo::create(
        &*db,
        CreateTaskRole {
            id: role_id.clone(),
            task_id: task.id.clone(),
            role: "implementer".to_owned(),
            coordination_mode: Some(db::CoordinationMode::Independent),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("TaskRole");
    for (actor_kind, actor_id) in [
        (ActorKind::Human, owner_id.clone()),
        (ActorKind::Agent, agent_id.clone()),
    ] {
        RoleMembershipRepo::add(
            &*db,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id: role_id.clone(),
                actor_kind,
                actor_id,
                status: db::RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("membership");
    }

    set_dispatch_state(&db, &task.id, "running", 2, &owner_id, &now).await;

    let unit_id = new_uuid_v4();
    let plan_artifact_id = new_uuid_v4();
    let plan_digest = digest(b"auto-plan");
    let receipt_digest = digest(b"auto-materialization-receipt");
    let request_id = new_uuid_v4();
    let materialization_id = new_uuid_v4();
    // The WorkUnit is allocated before the result that supplies the test's
    // trusted materialization Artifact; producer relations use the real writer.
    WorkUnitRepo::create(
        &*db,
        db::CreateWorkUnit {
            id: unit_id.clone(),
            task_id: task.id.clone(),
            repository_ids: vec![repo_id.clone()],
            parent_work_unit_id: None,
            title: "Result".to_owned(),
            scope: "Exact result".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(db::ActorRef::Agent(agent_id.clone())),
            requires_integration: true,
            provenance: None,
            artifact_input_ids: Vec::new(),
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: db::ActorRef::Human(owner_id.clone()),
            created_at: now.clone(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "work_unit.created".to_owned(),
            entity_type: "work_unit".to_owned(),
            entity_id: unit_id.clone(),
            actor_type: "human".to_owned(),
            actor_id: Some(owner_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: task.id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some(format!("auto-result-work-unit:{unit_id}")),
            payload_json: serde_json::json!({"task_id": task.id}).to_string(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("open repository WorkUnit");
    let group_id = new_uuid_v4();
    WorkspaceRepo::create_group_for_work_unit(
        &*db,
        CreateWorkspaceGroup {
            id: group_id.clone(),
            task_id: task.id.clone(),
            work_unit_id: unit_id.clone(),
            root_path: repo_dir.path().join("group").to_string_lossy().into_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("workspace group");
    let source_workspace = WorkUnitWorkspaceRepo::create_for_work_unit(
        &*db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: new_uuid_v4(),
                task_id: task.id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: repo_dir
                    .path()
                    .join("source")
                    .to_string_lossy()
                    .into_owned(),
                branch: "source".to_owned(),
                status: WorkspaceStatus::Ready,
                before_sha: Some("base-sha".to_owned()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: unit_id.clone(),
            workspace_group_id: group_id,
        },
    )
    .await
    .expect("source workspace");
    let service = WorkUnitService::new(
        Arc::clone(&db),
        Arc::new(EventBus::new(16)),
        repo_dir.path().to_path_buf(),
        Arc::new(::workspace::RepoCacheLockManager::new()),
        Arc::new(WorkspaceExecutionLockManager::new()),
    );
    let execution_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
             id, task_id, agent_id, role, status, workspace_id, before_sha, created_at,
             updated_at, actor_kind, actor_id, work_unit_id, work_unit_version
         ) VALUES (?, ?, ?, 'implementer', 'running', ?, 'base-sha', ?, ?,
                   'agent', ?, ?, 1)",
    )
    .bind(&execution_id)
    .bind(&task.id)
    .bind(&agent_id)
    .bind(&source_workspace.id)
    .bind(&now)
    .bind(&now)
    .bind(&agent_id)
    .bind(&unit_id)
    .execute(db.pool())
    .await
    .expect("running result Execution admission");
    sqlx::query(
        "UPDATE execution SET status = 'completed', after_sha = 'result-sha', updated_at = ?
         WHERE id = ?",
    )
    .bind(&now)
    .bind(&execution_id)
    .execute(db.pool())
    .await
    .expect("completed result Execution");
    if complete_work_unit {
        service
            .transition_system(&unit_id, 1, WorkUnitStatus::Completed, None)
            .await
            .expect("completed repository WorkUnit");
    }

    if include_plan {
        db::CollaborationRepo::create_artifact(
            &*db,
            db::CreateArtifact {
                id: plan_artifact_id.clone(),
                task_id: task.id.clone(),
                kind: db::ArtifactKind::WorkUnitPlan,
                storage_kind: db::ArtifactStorageKind::Inline,
                content: Some("{\"schema_version\":1}".to_owned()),
                content_ref: None,
                metadata_json: "{}".to_owned(),
                digest: Some(plan_digest.clone()),
                producer_execution_id: execution_id.clone(),
                created_at: now.clone(),
            },
            CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "artifact.created".to_owned(),
                entity_type: "artifact".to_owned(),
                entity_id: plan_artifact_id.clone(),
                actor_type: "human".to_owned(),
                actor_id: Some(owner_id.clone()),
                scope_type: "task".to_owned(),
                scope_id: task.id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: None,
                payload_json: "{}".to_owned(),
                created_at: now.clone(),
            },
        )
        .await
        .expect("plan Artifact with same-Task producer");
        sqlx::query(
            "INSERT INTO task_coordination_request (
                 id, task_id, authorization_version, mode, brief_json, objective_digest,
                 request_digest, idempotency_key, state, wake_id, execution_id,
                 plan_artifact_id, failure_code, failure_message, version, created_at,
                 updated_at, completed_at
             ) VALUES (?, ?, ?, 'prepare_and_execute', '{}', ?, ?, 'auto-request',
                       'materialized', NULL, NULL, ?, NULL, NULL, 1, ?, ?, ?)",
        )
        .bind(&request_id)
        .bind(&task.id)
        .bind(plan_authorization_version)
        .bind(digest(b"objective"))
        .bind(digest(b"request"))
        .bind(&plan_artifact_id)
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("coordination request");
        sqlx::query(
            "INSERT INTO task_coordination_plan (
                 artifact_id, task_id, request_id, authorization_version, plan_digest,
                 state, proposal_id, decision_id, version, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, 'materialized', NULL, NULL, 4, ?, ?)",
        )
        .bind(&plan_artifact_id)
        .bind(&task.id)
        .bind(&request_id)
        .bind(plan_authorization_version)
        .bind(&plan_digest)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("plan");
        sqlx::query(
            "INSERT INTO task_coordination_materialization (
                 id, task_id, request_id, plan_artifact_id, plan_digest,
                 authorization_version, task_version_before, task_version_after,
                 work_unit_ids_json, receipt_digest, created_by, created_at
             ) VALUES (?, ?, ?, ?, ?, 4, 1, 1, ?, ?, ?, ?)",
        )
        .bind(&materialization_id)
        .bind(&task.id)
        .bind(&request_id)
        .bind(&plan_artifact_id)
        .bind(&plan_digest)
        .bind(serde_json::json!([unit_id]).to_string())
        .bind(&receipt_digest)
        .bind(&owner_id)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("materialization");
    }
    let authorization_version = 4;
    sqlx::query(
        "UPDATE task_coordination
         SET mode = 'prepare_and_execute', authorization_version = ?,
             coordinator_task_role_id = ?, coordinator_actor_kind = 'human',
             coordinator_actor_id = ?, revoked_at = NULL, team_stale = 0
         WHERE task_id = ?",
    )
    .bind(authorization_version)
    .bind(&role_id)
    .bind(&owner_id)
    .bind(&task.id)
    .execute(db.pool())
    .await
    .expect("current prepare_and_execute authorization");
    AutoFixture {
        db,
        service,
        task_id: task.id,
        repo_id,
        owner_id,
        role_id,
        agent_id,
        unit_id,
        execution_id,
        source_workspace_id: source_workspace.id,
        plan_artifact_id,
        materialization_id,
        plan_digest,
        receipt_digest,
        _repo_dir: repo_dir,
    }
}

#[tokio::test]
async fn automatic_admission_requires_exact_current_plan_authorization_and_source() {
    let fixture = seed_auto_fixture(true).await;
    let admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("admission preflight")
        .expect("exact plan result admits");
    assert_eq!(admission.task_id, fixture.task_id);
    assert_eq!(admission.work_unit_id, fixture.unit_id);
    assert_eq!(admission.execution_id, fixture.execution_id);
    assert_eq!(
        admission.source.kind,
        WorkUnitAutoIntegrationSourceKind::PlanMaterialization
    );
    assert_eq!(admission.source.id, fixture.materialization_id);
    assert_eq!(
        admission.source.plan_artifact_id.as_deref(),
        Some(fixture.plan_artifact_id.as_str())
    );
    assert_eq!(
        admission.source.plan_digest.as_deref(),
        Some(fixture.plan_digest.as_str())
    );
    assert_eq!(admission.source.digest, fixture.receipt_digest);
    assert!(admission
        .idempotency_key
        .starts_with("auto-integration:v1:plan_materialization:"));
    assert!(admission.envelope_allows_integration);
    assert!(admission.envelope_allows_repository_write);

    set_dispatch_state(
        &fixture.db,
        &fixture.task_id,
        "paused",
        3,
        &fixture.owner_id,
        &now_rfc3339(),
    )
    .await;
    assert!(fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("paused preflight")
        .is_none());
    set_dispatch_state(
        &fixture.db,
        &fixture.task_id,
        "running",
        4,
        &fixture.owner_id,
        &now_rfc3339(),
    )
    .await;

    sqlx::query("UPDATE task_coordination SET mode = 'manual' WHERE task_id = ?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("manual");
    assert!(fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("manual preflight")
        .is_none());
    sqlx::query("UPDATE task_coordination SET mode = 'prepare_and_execute', revoked_at = ? WHERE task_id = ?")
        .bind(now_rfc3339())
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("revoke");
    assert!(fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("revoked preflight")
        .is_none());
    sqlx::query("UPDATE task_coordination SET revoked_at = NULL, team_stale = 1 WHERE task_id = ?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("stale team");
    assert!(fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("stale preflight")
        .is_none());
    sqlx::query("UPDATE task_coordination SET team_stale = 0, authorization_version = authorization_version + 1 WHERE task_id = ?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("new authorization");
    assert!(fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("stale materialization preflight")
        .is_none());
}

#[tokio::test]
async fn automatic_admission_uses_the_exact_compatible_plan_authorization_binding() {
    // The trusted fixture materialized under authorization 4 from a plan that
    // was authorized at 3; only the binding advances the plan by one version.
    let fixture = seed_auto_fixture_with_plan_authorization(3).await;
    let binding_id = new_uuid_v4();
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO task_coordination_plan_authorization_binding (
             id, task_id, plan_artifact_id, plan_request_id, plan_digest,
             plan_authorization_version, plan_version, task_version,
             authorization_version, team_digest, envelope_digest,
             coordinator_task_role_id, coordinator_actor_kind, coordinator_actor_id,
             request_execution_id, bound_by, idempotency_key, request_digest, created_at
         ) SELECT ?, ?, ?, request_id, ?, 3, 3, 1, 4,
                  team_digest, envelope_digest, ?, 'human', ?, ?, ?, 'auto-binding',
                  ?, ?
           FROM task_coordination_materialization
           JOIN task_coordination ON task_coordination.task_id = task_coordination_materialization.task_id
          WHERE task_coordination_materialization.id = ?",
    )
    .bind(&binding_id)
    .bind(&fixture.task_id)
    .bind(&fixture.plan_artifact_id)
    .bind(&fixture.plan_digest)
    .bind(&fixture.role_id)
    .bind(&fixture.owner_id)
    .bind(&fixture.execution_id)
    .bind(&fixture.owner_id)
    .bind(digest(b"binding-request"))
    .bind(&now)
    .bind(&fixture.materialization_id)
    .execute(fixture.db.pool())
    .await
    .expect("compatible V188 binding");
    let admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("binding preflight")
        .expect("bound plan admits");
    assert_eq!(
        admission.source.authorization_binding_id.as_deref(),
        Some(binding_id.as_str())
    );
    assert_eq!(
        admission.source.kind,
        WorkUnitAutoIntegrationSourceKind::PlanMaterialization
    );
}

#[tokio::test]
async fn automatic_write_admission_revalidates_pause_manual_revocation_and_staleness() {
    let fixture = seed_auto_fixture(true).await;
    let mut admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("admission preflight")
        .expect("exact plan result admits");
    let now = now_rfc3339();
    set_dispatch_state(
        &fixture.db,
        &fixture.task_id,
        "paused",
        3,
        &fixture.owner_id,
        &now,
    )
    .await;
    assert!(matches!(
        WorkUnitRepo::begin_automatic_integration(
            &*fixture.db,
            integration_input_for(&fixture, &admission.idempotency_key, &now),
            admission.clone(),
            integration_event_for(&fixture, &now),
        )
        .await,
        Err(db::DbError::VersionConflict)
    ));
    set_dispatch_state(
        &fixture.db,
        &fixture.task_id,
        "running",
        4,
        &fixture.owner_id,
        &now,
    )
    .await;
    admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("resumed admission preflight")
        .expect("resumed plan result admits");
    sqlx::query("UPDATE task_coordination SET mode = 'manual' WHERE task_id = ?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("manual");
    assert!(matches!(
        WorkUnitRepo::begin_automatic_integration(
            &*fixture.db,
            integration_input_for(&fixture, &admission.idempotency_key, &now),
            admission.clone(),
            integration_event_for(&fixture, &now),
        )
        .await,
        Err(db::DbError::VersionConflict)
    ));
    sqlx::query("UPDATE task_coordination SET mode = 'prepare_and_execute', revoked_at = ? WHERE task_id = ?")
        .bind(now_rfc3339())
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("revoke");
    assert!(matches!(
        WorkUnitRepo::begin_automatic_integration(
            &*fixture.db,
            integration_input_for(&fixture, &admission.idempotency_key, &now),
            admission.clone(),
            integration_event_for(&fixture, &now),
        )
        .await,
        Err(db::DbError::VersionConflict)
    ));
    sqlx::query("UPDATE task_coordination SET revoked_at = NULL, team_stale = 1 WHERE task_id = ?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("stale");
    assert!(matches!(
        WorkUnitRepo::begin_automatic_integration(
            &*fixture.db,
            integration_input_for(&fixture, &admission.idempotency_key, &now),
            admission.clone(),
            integration_event_for(&fixture, &now),
        )
        .await,
        Err(db::DbError::VersionConflict)
    ));
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM work_unit_integration WHERE task_id = ?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("integration count");
    assert_eq!(count, 0);
}

#[tokio::test]
async fn automatic_integration_admission_persists_receipt_and_replays_its_terminal_state() {
    let fixture = seed_auto_fixture(true).await;
    let admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("admission preflight")
        .expect("exact plan result admits");
    let now = now_rfc3339();
    let target_workspace = WorkspaceRepo::create(
        &*fixture.db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            worktree_path: std::env::temp_dir().to_string_lossy().into_owned(),
            branch: "target".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("base-sha".to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("integration workspace");
    let integration_input = CreateWorkUnitIntegration {
        id: new_uuid_v4(),
        task_id: fixture.task_id.clone(),
        work_unit_id: fixture.unit_id.clone(),
        execution_id: fixture.execution_id.clone(),
        source_workspace_id: fixture.source_workspace_id.clone(),
        source_branch: "source".to_owned(),
        source_sha: "result-sha".to_owned(),
        target_workspace_id: target_workspace.id.clone(),
        target_branch: target_workspace.branch.clone(),
        target_before_sha: "base-sha".to_owned(),
        operation_idempotency_key: admission.idempotency_key.clone(),
        started_at: now.clone(),
        created_at: now.clone(),
    };
    let event = CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "work_unit.integration_started".to_owned(),
        entity_type: "work_unit_integration".to_owned(),
        entity_id: integration_input.id.clone(),
        actor_type: "human".to_owned(),
        actor_id: Some(fixture.owner_id.clone()),
        scope_type: "task".to_owned(),
        scope_id: fixture.task_id.clone(),
        correlation_id: new_uuid_v4(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: None,
        payload_json: "{}".to_owned(),
        created_at: now.clone(),
    };
    let write = WorkUnitRepo::begin_automatic_integration(
        &*fixture.db,
        integration_input.clone(),
        admission.clone(),
        event.clone(),
    )
    .await
    .expect("admitted automatic integration");
    assert_eq!(
        write.integration.record.outcome,
        db::WorkUnitIntegrationOutcome::Running
    );
    assert_eq!(
        write.receipt.state,
        db::WorkUnitAutoIntegrationState::Running
    );
    assert_eq!(
        write.receipt.work_unit_integration_id.as_deref(),
        Some(write.integration.record.id.as_str())
    );
    let finished_integration = WorkUnitRepo::record_integration(
        &*fixture.db,
        db::RecordWorkUnitIntegration {
            id: write.integration.record.id.clone(),
            expected_version: write.integration.record.version,
            outcome: db::WorkUnitIntegrationOutcome::Success,
            target_after_sha: Some("after-sha".to_owned()),
            conflict_metadata_json: None,
            finished_at: now.clone(),
            updated_at: now.clone(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "work_unit.integration_succeeded".to_owned(),
            entity_type: "work_unit_integration".to_owned(),
            entity_id: write.integration.record.id.clone(),
            actor_type: "human".to_owned(),
            actor_id: Some(fixture.owner_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("integration success");
    assert_eq!(
        finished_integration.record.outcome,
        db::WorkUnitIntegrationOutcome::Success
    );
    let scheduler_triggers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_event
         WHERE event_type = 'work_unit.integration_succeeded'
           AND entity_id = ? AND scope_id = ?",
    )
    .bind(&finished_integration.record.id)
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("integration success event");
    assert_eq!(scheduler_triggers, 1);
    let receipt = WorkUnitRepo::finish_auto_integration_receipt(
        &*fixture.db,
        db::FinishWorkUnitAutoIntegration {
            task_id: fixture.task_id.clone(),
            idempotency_key: admission.idempotency_key.clone(),
            state: db::WorkUnitAutoIntegrationState::Succeeded,
            failure_code: None,
            failure_message: None,
            finished_at: now.clone(),
        },
    )
    .await
    .expect("receipt success");
    assert_eq!(receipt.state, db::WorkUnitAutoIntegrationState::Succeeded);
    assert_eq!(
        receipt.work_unit_integration_id,
        Some(finished_integration.record.id)
    );
    assert!(WorkUnitRepo::begin_automatic_integration(
        &*fixture.db,
        integration_input,
        admission.clone(),
        event,
    )
    .await
    .is_err());
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM work_unit_integration WHERE task_id = ? AND work_unit_id = ?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.unit_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("integration count");
    assert_eq!(count, 1);
}

#[tokio::test]
async fn automatic_admission_accepts_exact_quality_source_and_refuses_ambiguous_result() {
    // A completed fixture without plan provenance exercises the quality origin.
    let quality = seed_auto_fixture(false).await;
    let quality_id = new_uuid_v4();
    let now = now_rfc3339();
    insert_quality_source(&quality, &quality_id, &quality.owner_id, &now).await;
    let admission = quality
        .service
        .auto_integration_admission(&quality.unit_id)
        .await
        .expect("quality preflight")
        .expect("quality source admits");
    assert_eq!(
        admission.source.kind,
        WorkUnitAutoIntegrationSourceKind::QualityRequest
    );
    assert_eq!(admission.source.id, quality_id);
    assert_eq!(admission.source.version, Some(3));

    // A second completed Execution for the same WorkUnit version is ambiguous
    // and must not be selected by recency. Admit it while the WorkUnit is still
    // open, then complete the WorkUnit so the source itself remains valid.
    let ambiguous = seed_auto_fixture_inner(false, false).await;
    let ambiguous_id = new_uuid_v4();
    let ambiguous_now = now_rfc3339();
    insert_quality_source(
        &ambiguous,
        &ambiguous_id,
        &ambiguous.owner_id,
        &ambiguous_now,
    )
    .await;
    let second_execution = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
             id, task_id, agent_id, role, status, workspace_id, before_sha, created_at,
             updated_at, actor_kind, actor_id, work_unit_id, work_unit_version
         ) VALUES (?, ?, ?, 'implementer', 'running', ?, 'base-sha', ?, ?,
                   'agent', ?, ?, 1)",
    )
    .bind(&second_execution)
    .bind(&ambiguous.task_id)
    .bind(&ambiguous.agent_id)
    .bind(&ambiguous.source_workspace_id)
    .bind(&ambiguous_now)
    .bind(&ambiguous_now)
    .bind(&ambiguous.agent_id)
    .bind(&ambiguous.unit_id)
    .execute(ambiguous.db.pool())
    .await
    .expect("second result Execution admission");
    sqlx::query(
        "UPDATE execution SET status = 'completed', after_sha = 'other-sha', updated_at = ?
         WHERE id = ?",
    )
    .bind(&ambiguous_now)
    .bind(&second_execution)
    .execute(ambiguous.db.pool())
    .await
    .expect("second completed result");
    complete_auto_fixture(&ambiguous).await;
    assert!(ambiguous
        .service
        .auto_integration_admission(&ambiguous.unit_id)
        .await
        .expect("ambiguous preflight")
        .is_none());
}

#[tokio::test]
async fn automatic_admission_prefers_coherent_quality_and_rework_and_rejects_unrelated_links() {
    let fixture = seed_auto_fixture(false).await;
    let now = now_rfc3339();
    let reviewer_id = new_uuid_v4();
    UserRepo::create_user(
        &*fixture.db,
        &db::User {
            id: reviewer_id.clone(),
            email: format!("{reviewer_id}@example.invalid"),
            password_hash: "unused".to_owned(),
            display_name: Some("Reviewer".to_owned()),
            is_admin: false,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("reviewer");
    let reviewer_role_id = new_uuid_v4();
    let reviewer_configuration = serde_json::json!({
        "schema_version": 1,
        "capabilities": ["formal_review", "request_rework"],
        "rework": {
            "mode": "automatic",
            "allowed_destination_role_ids": [fixture.role_id],
            "next_review_role_id": reviewer_role_id,
            "correction_actor": {"kind": "original_contributor"},
            "review_actor": {"kind": "human", "id": reviewer_id},
        },
    })
    .to_string();
    TaskRoleRepo::create_with_configuration(
        &*fixture.db,
        CreateTaskRole {
            id: reviewer_role_id.clone(),
            task_id: fixture.task_id.clone(),
            role: "reviewer".to_owned(),
            coordination_mode: Some(db::CoordinationMode::Independent),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &reviewer_configuration,
    )
    .await
    .expect("reviewer role");
    RoleMembershipRepo::add(
        &*fixture.db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: reviewer_role_id.clone(),
            actor_kind: ActorKind::Human,
            actor_id: reviewer_id.clone(),
            status: db::RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("reviewer membership");
    // Adding the reviewer to the team invalidates the previous coordination
    // snapshot; the trusted fixture restores current authorization for the
    // exact team it just constructed.
    sqlx::query("UPDATE task_coordination SET team_stale = 0 WHERE task_id = ?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("renewed coordination team");
    let review_unit_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*fixture.db,
        db::CreateWorkUnit {
            id: review_unit_id.clone(),
            task_id: fixture.task_id.clone(),
            parent_work_unit_id: None,
            title: "Review correction".to_owned(),
            scope: "Review the exact result".to_owned(),
            execution_instructions: None,
            role: "reviewer".to_owned(),
            assigned_actor: Some(db::ActorRef::Human(reviewer_id.clone())),
            requires_integration: false,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: Vec::new(),
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: db::ActorRef::Human(fixture.owner_id.clone()),
            created_at: now.clone(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "work_unit.created".to_owned(),
            entity_type: "work_unit".to_owned(),
            entity_id: review_unit_id.clone(),
            actor_type: "human".to_owned(),
            actor_id: Some(fixture.owner_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some(format!("auto-review-work-unit:{review_unit_id}")),
            payload_json: serde_json::json!({"task_id": fixture.task_id}).to_string(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("review WorkUnit");
    sqlx::query(
        "INSERT INTO work_unit_review_subject (
             review_work_unit_id, task_id, reviewed_work_unit_id,
             reviewed_work_unit_version, result_execution_id, result_artifact_id,
             result_commit_sha, result_workspace_id, workspace_snapshot_digest, created_at
         ) VALUES (?, ?, ?, 1, ?, NULL, 'result-sha', ?, ?, ?)",
    )
    .bind(&review_unit_id)
    .bind(&fixture.task_id)
    .bind(&fixture.unit_id)
    .bind(&fixture.execution_id)
    .bind(&fixture.source_workspace_id)
    .bind(digest(b"reviewed-workspace-snapshot"))
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("review subject");
    let source_execution_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
             id, task_id, agent_id, role, status, created_at, updated_at,
             actor_kind, actor_id, work_unit_id, work_unit_version
         ) VALUES (?, ?, NULL, 'reviewer', 'running', ?, ?, 'human', ?, ?, 1)",
    )
    .bind(&source_execution_id)
    .bind(&fixture.task_id)
    .bind(&now)
    .bind(&now)
    .bind(&reviewer_id)
    .bind(&review_unit_id)
    .execute(fixture.db.pool())
    .await
    .expect("review execution authority");
    let report_content = serde_json::json!({
        "kind": "review_report",
        "verdict": "request_changes",
        "summary": "Correct the exact result",
        "criteria": [],
        "findings": [],
        "questions": [],
        "evidence_considered": [],
        "subject": {
            "task_id": fixture.task_id,
            "review_execution_id": source_execution_id,
            "workspace_id": null,
            "base_commit_sha": null,
            "head_commit_sha": null,
            "workspace_snapshot_digest": null,
            "reviewed_work_unit_id": fixture.unit_id,
            "reviewed_work_unit_version": 1,
            "reviewed_result": {"execution_id": fixture.execution_id},
        },
    })
    .to_string();
    let report_id = new_uuid_v4();
    let report_digest = digest(report_content.as_bytes());
    db::CollaborationRepo::create_execution_artifact_output(
        &*fixture.db,
        db::CreateArtifact {
            id: report_id.clone(),
            task_id: fixture.task_id.clone(),
            kind: db::ArtifactKind::ReviewReport,
            storage_kind: db::ArtifactStorageKind::Inline,
            content: Some(report_content),
            content_ref: None,
            metadata_json: "{}".to_owned(),
            digest: Some(report_digest.clone()),
            producer_execution_id: source_execution_id.clone(),
            created_at: now.clone(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "artifact.created".to_owned(),
            entity_type: "artifact".to_owned(),
            entity_id: report_id.clone(),
            actor_type: "human".to_owned(),
            actor_id: Some(reviewer_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("review report with exact producer");
    let reviewer_role_version: i64 =
        sqlx::query_scalar("SELECT version FROM task_role WHERE id = ?")
            .bind(&reviewer_role_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("reviewer role version");
    let intent_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO task_rework_automation_intent (
             id, task_id, source_execution_id, source_task_role_id,
             source_task_role_version, source_configuration_json, policy_digest,
             review_report_artifact_id, reviewed_work_unit_id,
             reviewed_work_unit_version, idempotency_key, state, block_reason,
             correction_work_unit_id, review_work_unit_id, rework_round,
             created_at, updated_at, completed_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 'auto-rework-quality', 'completed',
                   NULL, ?, ?, 1, ?, ?, ?)",
    )
    .bind(&intent_id)
    .bind(&fixture.task_id)
    .bind(&source_execution_id)
    .bind(&reviewer_role_id)
    .bind(reviewer_role_version)
    .bind(&reviewer_configuration)
    .bind(digest(b"policy"))
    .bind(&report_id)
    .bind(&fixture.unit_id)
    .bind(&fixture.unit_id)
    .bind(&review_unit_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("completed automatic rework intent");
    let quality_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO task_quality_route (
             task_id, route_id, route_kind, route_ref, request_count, budget_used,
             max_requests, created_at, updated_at
         ) VALUES (?, 'auto-rework-quality-route', 'source', ?, 1, 1, 16, ?, ?)",
    )
    .bind(&fixture.task_id)
    .bind(&reviewer_id)
    .bind(&now)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("quality route");
    sqlx::query(
        "INSERT INTO task_quality_request (
             id, task_id, source_kind, source_id, category, target_kind,
             target_task_role_id, target_actor_kind, target_actor_id, summary,
             findings_json, resolution_condition, state, handoff_id, work_unit_id,
             budget_round, source_digest, request_digest, idempotency_key,
             created_by_kind, created_by_id, version, created_at, updated_at,
             route_id, route_round, route_limit
         ) VALUES (?, ?, 'review_report', ?, 'delivery_correction', 'implementation',
                   ?, 'human', ?, 'Correct', '[]', 'Reviewed', 'work_created', NULL, ?,
                   1, ?, ?, 'auto-rework-quality', 'human', ?, 1, ?, ?,
                   'auto-rework-quality-route', 1, 16)",
    )
    .bind(&quality_id)
    .bind(&fixture.task_id)
    .bind(&report_id)
    .bind(&fixture.role_id)
    .bind(&fixture.owner_id)
    .bind(&fixture.unit_id)
    .bind(&report_digest)
    .bind(digest(b"quality-request-coherent"))
    .bind(&fixture.owner_id)
    .bind(&now)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("coherent quality request");
    let admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("coherent preflight")
        .expect("coherent quality/rework admits");
    assert_eq!(
        admission.source.kind,
        WorkUnitAutoIntegrationSourceKind::ReworkIntent
    );
    assert_eq!(admission.source.id, intent_id);

    let target_workspace = WorkspaceRepo::create(
        &*fixture.db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            worktree_path: std::env::temp_dir().to_string_lossy().into_owned(),
            branch: "target".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("base-sha".to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("integration workspace");
    let mut input = integration_input_for(&fixture, &admission.idempotency_key, &now);
    input.target_workspace_id = target_workspace.id.clone();
    input.target_branch = target_workspace.branch.clone();
    sqlx::query("UPDATE task_quality_request SET source_id = 'unrelated-report' WHERE id = ?")
        .bind(&quality_id)
        .execute(fixture.db.pool())
        .await
        .expect("unrelated quality link");
    assert!(fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("unrelated preflight")
        .is_none());
    assert!(matches!(
        WorkUnitRepo::begin_automatic_integration(
            &*fixture.db,
            input.clone(),
            admission.clone(),
            integration_event_for(&fixture, &now),
        )
        .await,
        Err(db::DbError::VersionConflict)
    ));
    sqlx::query("UPDATE task_quality_request SET source_id = ? WHERE id = ?")
        .bind(&report_id)
        .bind(&quality_id)
        .execute(fixture.db.pool())
        .await
        .expect("restore coherent quality link");
    WorkUnitRepo::begin_automatic_integration(
        &*fixture.db,
        input,
        admission,
        integration_event_for(&fixture, &now),
    )
    .await
    .expect("coherent quality/rework writes under one admission transaction");
}

#[tokio::test]
async fn terminal_auto_integration_receipt_blocks_fresh_keys_and_continuation() {
    let fixture = seed_auto_fixture(true).await;
    let admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("admission preflight")
        .expect("exact plan result admits");
    let receipt = WorkUnitRepo::record_auto_integration_failure(
        &*fixture.db,
        admission.clone(),
        "automatic_integration_failed",
        "test failure",
        &now_rfc3339(),
    )
    .await
    .expect("terminal failure receipt");
    assert_eq!(receipt.state, db::WorkUnitAutoIntegrationState::Failed);
    assert_eq!(receipt.source_id, fixture.materialization_id);
    assert!(
        WorkUnitRepo::record_auto_integration_failure(
            &*fixture.db,
            admission.clone(),
            "automatic_integration_failed",
            "different failure",
            &now_rfc3339(),
        )
        .await
        .expect("replay receipt")
        .failure_message
        .as_deref()
            == Some("test failure")
    );
    assert!(!fixture
        .service
        .continue_automatic_integration(&fixture.unit_id)
        .await
        .expect("terminal receipt is respected"));
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM work_unit_auto_integration_receipt
         WHERE task_id = ? AND work_unit_id = ?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.unit_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("receipt count");
    assert_eq!(count, 1);
}

#[tokio::test]
async fn automatic_admission_does_not_read_a_latest_execution_or_create_on_manual_mode() {
    let fixture = seed_auto_fixture(true).await;
    sqlx::query("UPDATE task_coordination SET mode = 'manual' WHERE task_id = ?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("manual mode");
    assert!(fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("manual preflight")
        .is_none());
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM work_unit_auto_integration_receipt WHERE task_id = ?",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("receipt count");
    assert_eq!(count, 0);
    let unit = WorkUnitRepo::get_by_id(&*fixture.db, &fixture.unit_id)
        .await
        .expect("unit")
        .expect("unit row");
    assert_eq!(unit.status, WorkUnitStatus::Completed);
}

#[tokio::test]
async fn stale_automatic_parent_terminalizes_only_after_live_process_lock_release() {
    let fixture = seed_auto_fixture(true).await;
    let admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("admission preflight")
        .expect("exact plan result admits");
    let now = now_rfc3339();
    let target_workspace = WorkspaceRepo::create(
        &*fixture.db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            worktree_path: fixture
                ._repo_dir
                .path()
                .join("stale-target")
                .to_string_lossy()
                .into_owned(),
            branch: "target".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("base-sha".to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("integration workspace");
    let mut input = integration_input_for(&fixture, &admission.idempotency_key, &now);
    input.target_workspace_id = target_workspace.id.clone();
    input.target_branch = target_workspace.branch.clone();
    let write = WorkUnitRepo::begin_automatic_integration(
        &*fixture.db,
        input,
        admission.clone(),
        integration_event_for(&fixture, &now),
    )
    .await
    .expect("admitted running automatic parent");
    assert_eq!(
        write.integration.record.outcome,
        db::WorkUnitIntegrationOutcome::Running
    );
    assert_eq!(
        write.receipt.state,
        db::WorkUnitAutoIntegrationState::Running
    );

    // A later coordination authorization no longer covers the admitted parent.
    sqlx::query(
        "UPDATE task_coordination
         SET authorization_version = authorization_version + 1
         WHERE task_id = ?",
    )
    .bind(&fixture.task_id)
    .execute(fixture.db.pool())
    .await
    .expect("new coordination authorization");

    // A live cross-process owner keeps the exact Task operation lock. Recovery
    // must leave the running parent and receipt untouched rather than abandon
    // work another process still owns.
    let manager = crate::task_integration_operation::TaskIntegrationOperationManager::new(
        Arc::clone(&fixture.db),
        fixture._repo_dir.path().to_path_buf(),
    );
    let live_lock = manager
        .try_work_unit_cleanup_task_lock(&fixture.task_id)
        .await
        .expect("live process lock lookup")
        .expect("live process owns the Task lock");
    let live_error = fixture
        .service
        .continue_automatic_integration(&fixture.unit_id)
        .await
        .expect_err("live cross-process integration is never abandoned");
    assert!(matches!(live_error, crate::ServiceError::Conflict(_)));
    let still_running =
        WorkUnitRepo::get_integration_by_id(&*fixture.db, &write.integration.record.id)
            .await
            .expect("running parent lookup")
            .expect("running parent row");
    assert_eq!(
        still_running.outcome,
        db::WorkUnitIntegrationOutcome::Running
    );
    let still_running_receipt = WorkUnitRepo::get_auto_integration_receipt_by_key(
        &*fixture.db,
        &fixture.task_id,
        &admission.idempotency_key,
    )
    .await
    .expect("running receipt lookup")
    .expect("running receipt row");
    assert_eq!(
        still_running_receipt.state,
        db::WorkUnitAutoIntegrationState::Running
    );

    drop(live_lock);
    assert!(!fixture
        .service
        .continue_automatic_integration(&fixture.unit_id)
        .await
        .expect("stale automatic parent terminalizes after the live owner exits"));
    let parent = WorkUnitRepo::get_integration_by_id(&*fixture.db, &write.integration.record.id)
        .await
        .expect("terminal parent lookup")
        .expect("terminal parent row");
    assert_eq!(parent.outcome, db::WorkUnitIntegrationOutcome::Failed);
    let receipt = WorkUnitRepo::get_auto_integration_receipt_by_key(
        &*fixture.db,
        &fixture.task_id,
        &admission.idempotency_key,
    )
    .await
    .expect("terminal receipt lookup")
    .expect("terminal receipt row");
    assert_eq!(receipt.state, db::WorkUnitAutoIntegrationState::Failed);
    let running_integrations: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM work_unit_integration WHERE task_id = ? AND outcome = 'running'",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("active integration slot");
    assert_eq!(running_integrations, 0, "terminalization releases the slot");
}

#[tokio::test]
async fn running_manual_integration_keeps_automatic_begin_retryable_without_failure_receipt() {
    let fixture = seed_auto_fixture(true).await;
    let admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("admission preflight")
        .expect("exact plan result admits");
    let now = now_rfc3339();
    let target_workspace = WorkspaceRepo::create(
        &*fixture.db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            worktree_path: fixture
                ._repo_dir
                .path()
                .join("busy-target")
                .to_string_lossy()
                .into_owned(),
            branch: "target".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("base-sha".to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("integration workspace");
    let mut manual_input = integration_input_for(&fixture, "manual-running-slot", &now);
    manual_input.target_workspace_id = target_workspace.id.clone();
    manual_input.target_branch = target_workspace.branch.clone();
    let manual = WorkUnitRepo::begin_integration(
        &*fixture.db,
        manual_input,
        integration_event_for(&fixture, &now),
    )
    .await
    .expect("other running integration");
    assert_eq!(
        manual.record.outcome,
        db::WorkUnitIntegrationOutcome::Running
    );

    let mut automatic_input = integration_input_for(&fixture, &admission.idempotency_key, &now);
    automatic_input.target_workspace_id = target_workspace.id.clone();
    automatic_input.target_branch = target_workspace.branch.clone();
    let error = WorkUnitRepo::begin_automatic_integration(
        &*fixture.db,
        automatic_input,
        admission.clone(),
        integration_event_for(&fixture, &now),
    )
    .await
    .expect_err("busy Task integration slot is retryable");
    assert!(matches!(error, db::DbError::TaskIntegrationOperationBusy));
    let receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM work_unit_auto_integration_receipt
         WHERE task_id = ? AND work_unit_id = ?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.unit_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("automatic receipt count");
    assert_eq!(receipts, 0, "a busy slot must not create a failure receipt");
    let running: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM work_unit_integration WHERE task_id = ? AND outcome = 'running'",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("running integration count");
    assert_eq!(running, 1);
}

#[tokio::test]
async fn automatic_begin_reuses_exact_concurrent_manual_success_without_duplicate_effects() {
    let fixture = seed_auto_fixture(true).await;
    let admission = fixture
        .service
        .auto_integration_admission(&fixture.unit_id)
        .await
        .expect("admission preflight")
        .expect("exact plan result admits");
    let now = now_rfc3339();
    let target_workspace = WorkspaceRepo::create(
        &*fixture.db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            worktree_path: fixture
                ._repo_dir
                .path()
                .join("manual-success-target")
                .to_string_lossy()
                .into_owned(),
            branch: "target".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("base-sha".to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("integration workspace");
    let mut manual_input = integration_input_for(&fixture, "manual-exact-success", &now);
    manual_input.target_workspace_id = target_workspace.id.clone();
    manual_input.target_branch = target_workspace.branch.clone();
    let manual = WorkUnitRepo::begin_integration(
        &*fixture.db,
        manual_input,
        integration_event_for(&fixture, &now),
    )
    .await
    .expect("manual integration begins");
    let manual_id = manual.record.id.clone();
    WorkUnitRepo::record_integration(
        &*fixture.db,
        db::RecordWorkUnitIntegration {
            id: manual_id.clone(),
            expected_version: manual.record.version,
            outcome: db::WorkUnitIntegrationOutcome::Success,
            target_after_sha: Some("manual-after-sha".to_owned()),
            conflict_metadata_json: None,
            finished_at: now.clone(),
            updated_at: now.clone(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "work_unit.integration_succeeded".to_owned(),
            entity_type: "work_unit_integration".to_owned(),
            entity_id: manual_id.clone(),
            actor_type: "human".to_owned(),
            actor_id: Some(fixture.owner_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("manual integration succeeds");

    let mut automatic_input = integration_input_for(&fixture, &admission.idempotency_key, &now);
    automatic_input.target_workspace_id = target_workspace.id.clone();
    automatic_input.target_branch = target_workspace.branch.clone();
    let automatic_event = integration_event_for(&fixture, &now);
    let automatic_event_id = automatic_event.id.clone();
    let error = WorkUnitRepo::begin_automatic_integration(
        &*fixture.db,
        automatic_input,
        admission.clone(),
        automatic_event,
    )
    .await
    .expect_err("the exact manual success is reused");
    assert!(matches!(
        error,
        db::DbError::WorkUnitIntegrationAlreadySucceeded
    ));

    let receipt = WorkUnitRepo::get_auto_integration_receipt_by_key(
        &*fixture.db,
        &fixture.task_id,
        &admission.idempotency_key,
    )
    .await
    .expect("reused receipt lookup")
    .expect("reused receipt row");
    assert_eq!(receipt.state, db::WorkUnitAutoIntegrationState::Succeeded);
    assert_eq!(
        receipt.work_unit_integration_id.as_deref(),
        Some(manual_id.as_str())
    );
    let parents: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM work_unit_integration WHERE task_id = ? AND work_unit_id = ?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.unit_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("parent integration count");
    assert_eq!(parents, 1, "no duplicate parent integration");
    let parent = WorkUnitRepo::get_integration_by_id(&*fixture.db, &manual_id)
        .await
        .expect("manual parent lookup")
        .expect("manual parent row");
    assert_eq!(
        parent.target_after_sha.as_deref(),
        Some("manual-after-sha"),
        "no duplicate Git effect overwrote the manual result"
    );
    let success_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_event
         WHERE event_type = 'work_unit.integration_succeeded' AND scope_id = ?",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("success event count");
    assert_eq!(success_events, 1, "no duplicate success event");
    let automatic_started: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM domain_event WHERE id = ?")
            .bind(&automatic_event_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("automatic started event count");
    assert_eq!(automatic_started, 0, "no automatic start event was written");
}

mod parent_outcome;
