//! Exact recovery queue, pause/revocation fences and immutable receipt tests.
use super::*;
use db::{TaskCoordinationRepo, TaskRepositorySetRepo, WorkUnitRepositoryIntegrationRepo};

struct RecoveryFixture {
    fixture: Fixture,
    _root: tempfile::TempDir,
    unit_id: String,
    integration_id: String,
    source_workspace_id: String,
    target_workspace_id: String,
    execution_id: String,
    repo_id: String,
}

async fn recovery_fixture(suffix: &str) -> RecoveryFixture {
    let mut fixture = fixture(suffix).await;
    let now = now_rfc3339();
    let workspace_root = tempfile::TempDir::new().expect("workspace temp dir");
    let repo_id = new_uuid_v4();
    db::RepoRepo::create(
        &*fixture.db,
        db::CreateRepo {
            id: repo_id.clone(),
            project_id: format!("quality-project-{suffix}"),
            name: "auto-integration-visibility".to_owned(),
            remote_url: String::new(),
            local_path: None,
            work_mode: db::WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("repo");
    let current = db::TaskRepositorySetRepo::get_current(&*fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    let task = TaskRepo::get_by_id(&*fixture.db, &fixture.task_id, false)
        .await
        .unwrap()
        .unwrap();
    let repositories = vec![db::TaskRepositoryWrite {
        repo_id: repo_id.clone(),
        role: db::TaskRepositoryRole::Primary,
    }];
    let mut tx = fixture
        .db
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .unwrap();
    let task = TaskRepo::replace_repositories_in_tx(
        &*fixture.db,
        &mut tx,
        &fixture.task_id,
        task.version,
        &repositories,
        &now,
    )
    .await
    .unwrap();
    db::TaskRepositorySetRepo::create_revision_in_tx(
        &*fixture.db,
        &mut tx,
        db::CreateTaskRepositorySetRevision {
            task_id: fixture.task_id.clone(),
            expected_current_revision: current.revision,
            expected_current_digest: current.digest,
            repositories,
            source_kind: "test_fixture_repository_change".to_owned(),
            source_ref: None,
            decision_id: None,
            human_decision_request_id: None,
            force_new_revision: false,
            created_at: now.clone(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    fixture.task_version = task.version;
    // The result Execution must not use the fixture's orchestration-capable
    // planner role, which is reserved for exact leased orchestrator wakes.
    let implementer_role_id = new_uuid_v4();
    TaskRoleRepo::create_with_configuration(
        &*fixture.db,
        CreateTaskRole {
            id: implementer_role_id.clone(),
            task_id: fixture.task_id.clone(),
            role: "implementer".to_owned(),
            coordination_mode: Some(CoordinationMode::Independent),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        r#"{"schema_version":1,"display_label":null,"capabilities":[],"rework":null}"#,
    )
    .await
    .expect("implementer role");
    RoleMembershipRepo::add(
        &*fixture.db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: implementer_role_id.clone(),
            actor_kind: ActorKind::Human,
            actor_id: fixture.user_id.clone(),
            status: db::RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("implementer membership");
    RoleMembershipRepo::add(
        &*fixture.db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: implementer_role_id,
            actor_kind: ActorKind::Agent,
            actor_id: format!("quality-agent-{suffix}"),
            status: db::RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();

    let unit_id = new_uuid_v4();
    let source_workspace_id = new_uuid_v4();
    let target_workspace_id = new_uuid_v4();
    let group_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO work_unit (
             id, task_id, parent_work_unit_id, title, scope, status, role,
             assigned_actor_kind, assigned_actor_id, requires_integration,
             provenance_kind, provenance_id, provenance_actor_kind,
             review_approval_gate_id, review_approval_line_id,
             created_by_kind, created_by_id, version, created_at, updated_at
         ) VALUES (?, ?, NULL, 'Automatic integration result', 'Exact result', 'completed',
                   'implementer', NULL, NULL, 1, NULL, NULL, NULL, NULL, NULL,
                   'human', ?, 2, ?, ?)",
    )
    .bind(&unit_id)
    .bind(&fixture.task_id)
    .bind(&fixture.user_id)
    .bind(&now)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("completed integration WorkUnit");
    WorkspaceRepo::create_group_for_work_unit(
        &*fixture.db,
        CreateWorkspaceGroup {
            id: group_id.clone(),
            task_id: fixture.task_id.clone(),
            work_unit_id: unit_id.clone(),
            root_path: workspace_root
                .path()
                .join("group")
                .to_string_lossy()
                .into_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("workspace group");
    let source_workspace = WorkUnitWorkspaceRepo::create_for_work_unit(
        &*fixture.db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: source_workspace_id.clone(),
                task_id: fixture.task_id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: workspace_root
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
    let target_workspace = WorkspaceRepo::create(
        &*fixture.db,
        CreateWorkspace {
            id: target_workspace_id,
            task_id: fixture.task_id.clone(),
            repo_id: repo_id.clone(),
            worktree_path: workspace_root
                .path()
                .join("target")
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
    .expect("target integration workspace");

    let execution_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
             id, task_id, agent_id, role, status, workspace_id, after_sha,
             created_at, updated_at, actor_kind, actor_id
         ) VALUES (?, ?, NULL, 'implementer', 'completed', ?, 'result-sha', ?, ?, 'human', ?)",
    )
    .bind(&execution_id)
    .bind(&fixture.task_id)
    .bind(&source_workspace.id)
    .bind(&now)
    .bind(&now)
    .bind(&fixture.user_id)
    .execute(fixture.db.pool())
    .await
    .expect("completed result Execution");
    sqlx::query("UPDATE execution SET work_unit_id = ?, work_unit_version = 1 WHERE id = ?")
        .bind(&unit_id)
        .bind(&execution_id)
        .execute(fixture.db.pool())
        .await
        .expect("bind completed Execution to WorkUnit");

    let revision = TaskRepositorySetRepo::get_current(&*fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap()
        .revision;
    TaskRepositorySetRepo::pin_work_unit(&*fixture.db, &unit_id, &fixture.task_id, revision)
        .await
        .unwrap();
    let integration_id = new_uuid_v4();
    sqlx::query("INSERT INTO work_unit_integration(id,task_id,work_unit_id,execution_id,source_workspace_id,source_branch,source_sha,target_workspace_id,target_branch,target_before_sha,operation_idempotency_key,outcome,version,started_at,created_at,updated_at) VALUES(?,?,?,?,?,'source','result-sha',?,'target','base-sha',?,'running',1,?,?,?)")
        .bind(&integration_id).bind(&fixture.task_id).bind(&unit_id).bind(&execution_id).bind(&source_workspace_id).bind(&target_workspace.id).bind(format!("original-conflict:{integration_id}")).bind(&now).bind(&now).bind(&now).execute(fixture.db.pool()).await.unwrap();
    let child = WorkUnitRepositoryIntegrationRepo::create(
        &*fixture.db,
        db::CreateWorkUnitRepositoryIntegration {
            id: new_uuid_v4(),
            work_unit_integration_id: integration_id.clone(),
            task_id: fixture.task_id.clone(),
            work_unit_id: unit_id.clone(),
            execution_id: execution_id.clone(),
            repository_set_revision: revision,
            repo_id: repo_id.clone(),
            source_workspace_id: source_workspace_id.clone(),
            source_branch: "source".to_owned(),
            source_sha: "result-sha".to_owned(),
            target_workspace_id: target_workspace.id.clone(),
            target_branch: "target".to_owned(),
            target_before_sha: "base-sha".to_owned(),
            started_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();
    WorkUnitRepositoryIntegrationRepo::transition(
        &*fixture.db,
        &child.id,
        child.version,
        db::WorkUnitRepositoryIntegrationOutcome::Conflict,
        None,
        Some(r#"{"kind":"merge_conflict"}"#),
        Some(&now),
        &now,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE work_unit_integration SET outcome='conflict',conflict_metadata_json=?,version=2,finished_at=?,updated_at=? WHERE id=?").bind(r#"{"kind":"merge_conflict"}"#).bind(&now).bind(&now).bind(&integration_id).execute(fixture.db.pool()).await.unwrap();
    switch_to_prepare_and_execute(&fixture, &format!("authorize-recovery-{suffix}")).await;
    // Use the ordinary durable launch intent. No provider is started by this test.
    let dispatch = db::TaskLifecycleRepo::get_task_dispatch(&*fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    db::TaskLifecycleRepo::transition_task_dispatch(
        &*fixture.db,
        db::TransitionTaskDispatch {
            task_id: fixture.task_id.clone(),
            operation: db::TaskDispatchOperation::Launch,
            state: db::TaskDispatchState::Running,
            expected_intent_version: dispatch.version,
            requested_by_kind: "human".to_owned(),
            requested_by_id: Some(fixture.user_id.clone()),
            reason: None,
            idempotency_key: "recovery-launch".to_owned(),
            request_digest: "a".repeat(64),
            receipt_id: new_uuid_v4(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .unwrap();
    RecoveryFixture {
        fixture,
        _root: workspace_root,
        unit_id,
        integration_id,
        source_workspace_id,
        target_workspace_id: target_workspace.id,
        execution_id,
        repo_id,
    }
}

#[tokio::test]
async fn integration_recovery_restart_reuses_exact_request_and_one_budget_turn() {
    let f = recovery_fixture("recover-once").await;
    let before = TaskCoordinationRepo::get_task_coordination(&*f.fixture.db, &f.fixture.task_id)
        .await
        .unwrap()
        .unwrap()
        .turn_count;
    f.fixture
        .service
        .process_integration_recoveries(10)
        .await
        .unwrap();
    let request_id: String = sqlx::query_scalar(
        "SELECT request_id FROM work_unit_integration_recovery WHERE integration_id=?",
    )
    .bind(&f.integration_id)
    .fetch_one(f.fixture.db.pool())
    .await
    .unwrap();
    let request = TaskCoordinationRepo::get_task_coordination_request(&*f.fixture.db, &request_id)
        .await
        .unwrap()
        .unwrap();
    assert!(request.brief_json.contains("result-sha"));
    assert!(request.brief_json.contains(&f.repo_id));
    let restarted = TaskCoordinationService::new(f.fixture.db.clone(), Arc::new(EventBus::new(32)));
    restarted.process_integration_recoveries(10).await.unwrap();
    let after = TaskCoordinationRepo::get_task_coordination(&*f.fixture.db, &f.fixture.task_id)
        .await
        .unwrap()
        .unwrap()
        .turn_count;
    assert_eq!(after, before + 1);
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM task_coordination_request WHERE task_id=? AND idempotency_key LIKE 'integration-recovery-plan:%'").bind(&f.fixture.task_id).fetch_one(f.fixture.db.pool()).await.unwrap();
    assert_eq!(count, 1);
    let original: String =
        sqlx::query_scalar("SELECT outcome FROM work_unit_integration WHERE id=?")
            .bind(&f.integration_id)
            .fetch_one(f.fixture.db.pool())
            .await
            .unwrap();
    assert_eq!(original, "conflict");
    let blockers = f
        .fixture
        .service
        .overview(&f.fixture.task_id, &f.fixture.user_id)
        .await
        .unwrap()
        .blockers;
    assert!(blockers
        .iter()
        .any(|b| b.code == "integration.recovery.planning"));
}

#[tokio::test]
async fn integration_recovery_paused_and_revoked_tasks_do_not_create_a_turn() {
    let f = recovery_fixture("recover-paused").await;
    let dispatch = db::TaskLifecycleRepo::get_task_dispatch(&*f.fixture.db, &f.fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    db::TaskLifecycleRepo::transition_task_dispatch(
        &*f.fixture.db,
        db::TransitionTaskDispatch {
            task_id: f.fixture.task_id.clone(),
            operation: db::TaskDispatchOperation::Pause,
            state: db::TaskDispatchState::Paused,
            expected_intent_version: dispatch.version,
            requested_by_kind: "human".to_owned(),
            requested_by_id: Some(f.fixture.user_id.clone()),
            reason: None,
            idempotency_key: "recovery-paused".to_owned(),
            request_digest: "b".repeat(64),
            receipt_id: new_uuid_v4(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .unwrap();
    f.fixture
        .service
        .process_integration_recoveries(10)
        .await
        .unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM work_unit_integration_recovery WHERE task_id=?")
            .bind(&f.fixture.task_id)
            .fetch_one(f.fixture.db.pool())
            .await
            .unwrap();
    assert_eq!(count, 0);
    let dispatch = db::TaskLifecycleRepo::get_task_dispatch(&*f.fixture.db, &f.fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    db::TaskLifecycleRepo::transition_task_dispatch(
        &*f.fixture.db,
        db::TransitionTaskDispatch {
            task_id: f.fixture.task_id.clone(),
            operation: db::TaskDispatchOperation::Resume,
            state: db::TaskDispatchState::Running,
            expected_intent_version: dispatch.version,
            requested_by_kind: "human".to_owned(),
            requested_by_id: Some(f.fixture.user_id.clone()),
            reason: None,
            idempotency_key: "recovery-running".to_owned(),
            request_digest: "b".repeat(64),
            receipt_id: new_uuid_v4(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE task_coordination SET revoked_at=? WHERE task_id=?")
        .bind(now_rfc3339())
        .bind(&f.fixture.task_id)
        .execute(f.fixture.db.pool())
        .await
        .unwrap();
    f.fixture
        .service
        .process_integration_recoveries(10)
        .await
        .unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM work_unit_integration_recovery WHERE task_id=?")
            .bind(&f.fixture.task_id)
            .fetch_one(f.fixture.db.pool())
            .await
            .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn integration_recovery_source_and_terminal_conflict_cannot_be_rewritten() {
    let f = recovery_fixture("recover-immutable").await;
    f.fixture
        .service
        .process_integration_recoveries(10)
        .await
        .unwrap();
    assert!(sqlx::query(
        "UPDATE work_unit_integration_recovery SET source_execution_id='other' WHERE task_id=?"
    )
    .bind(&f.fixture.task_id)
    .execute(f.fixture.db.pool())
    .await
    .is_err());
    assert!(sqlx::query(
        "UPDATE work_unit_integration SET outcome='success',target_after_sha='invented' WHERE id=?"
    )
    .bind(&f.integration_id)
    .execute(f.fixture.db.pool())
    .await
    .is_err());
}

#[tokio::test]
async fn integration_recovery_settlement_requires_reviewed_target_and_current_authority() {
    let f = recovery_fixture("recover-settlement-fence").await;
    f.fixture
        .service
        .process_integration_recoveries(10)
        .await
        .unwrap();
    let id: String =
        sqlx::query_scalar("SELECT id FROM work_unit_integration_recovery WHERE task_id=?")
            .bind(&f.fixture.task_id)
            .fetch_one(f.fixture.db.pool())
            .await
            .unwrap();
    let result=sqlx::query("INSERT INTO work_unit_integration(id,task_id,work_unit_id,execution_id,source_workspace_id,source_branch,source_sha,target_workspace_id,target_branch,target_before_sha,operation_idempotency_key,outcome,version,started_at,created_at,updated_at) VALUES(?,?,?,?,?,'source','result-sha',?,'target','unreviewed',?,'running',1,?,?,?)")
        .bind(new_uuid_v4()).bind(&f.fixture.task_id).bind(&f.unit_id).bind(&f.execution_id).bind(&f.source_workspace_id).bind(&f.target_workspace_id).bind(format!("integration-recovery-settle:{id}")).bind(now_rfc3339()).bind(now_rfc3339()).bind(now_rfc3339()).execute(f.fixture.db.pool()).await;
    let error = result.expect_err("no review/target proof may be fabricated");
    assert!(
        error
            .to_string()
            .contains("integration recovery settlement authority"),
        "{error}"
    );
}

#[tokio::test]
async fn integration_recovery_new_authorization_keeps_old_attempt_and_replans_once() {
    let f = recovery_fixture("recover-reauthorize").await;
    f.fixture
        .service
        .process_integration_recoveries(10)
        .await
        .unwrap();
    let old = db::TaskCoordinationRepo::get_task_coordination(&*f.fixture.db, &f.fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    let old_request: String =
        sqlx::query_scalar("SELECT request_id FROM work_unit_integration_recovery WHERE task_id=?")
            .bind(&f.fixture.task_id)
            .fetch_one(f.fixture.db.pool())
            .await
            .unwrap();
    let task = TaskRepo::get_by_id(&*f.fixture.db, &f.fixture.task_id, false)
        .await
        .unwrap()
        .unwrap();
    f.fixture
        .service
        .authorize(
            &f.fixture.task_id,
            &f.fixture.user_id,
            services::AuthorizationInput {
                expected_task_version: task.version,
                expected_coordination_version: old.authorization_version,
                mode: db::TaskCoordinationMode::PrepareAndExecute,
                coordinator_task_role_id: old.coordinator_task_role_id.clone(),
                coordinator_actor: old.coordinator_actor.clone(),
                envelope: Some(
                    serde_json::to_value(services::CoordinationEnvelope {
                        max_work_units: 8,
                        ..Default::default()
                    })
                    .unwrap(),
                ),
                idempotency_key: "explicit-new-authorization".to_owned(),
            },
        )
        .await
        .unwrap();
    f.fixture
        .service
        .process_integration_recoveries(10)
        .await
        .unwrap();
    f.fixture
        .service
        .process_integration_recoveries(10)
        .await
        .unwrap();
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM work_unit_integration_recovery WHERE task_id=? ORDER BY created_at,id",
    )
    .bind(&f.fixture.task_id)
    .fetch_all(f.fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(states, vec!["superseded", "planning"]);
    let old_request_after:String=sqlx::query_scalar("SELECT request_id FROM work_unit_integration_recovery WHERE task_id=? AND state='superseded'").bind(&f.fixture.task_id).fetch_one(f.fixture.db.pool()).await.unwrap();
    assert_eq!(old_request_after, old_request);
    let turns = db::TaskCoordinationRepo::get_task_coordination(&*f.fixture.db, &f.fixture.task_id)
        .await
        .unwrap()
        .unwrap()
        .turn_count;
    assert_eq!(turns, old.turn_count + 1);
}
