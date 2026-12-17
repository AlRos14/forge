//! Focused domain tests for typed executor-availability continuation.
//! Touched invariants: INV-016, INV-018, INV-022, INV-030 and INV-038.
//!
//! The persisted routing snapshot is the only authority: assistant text and
//! generic failure reasons never create an availability wait or refund budget.
//! Fixtures use the normal WorkUnit admission contract; database guards stay
//! intact and no failed Execution is inserted directly.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{Duration as ChronoDuration, Utc};
use db::{
    create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations, ActorKind, ActorRef, AgentRepo,
    CoordinationMode, CreateAgent, CreateDomainEvent, CreateExecution, CreateProject, CreateRepo,
    CreateRoleMembership, CreateTask, CreateTaskRole, CreateWorkUnit, CreateWorkUnitExecution,
    CreateWorkUnitWorkspace, CreateWorkspace, CreateWorkspaceGroup, CreateWorkspaceLease,
    DomainEventRepo, ExecutionRepo, ExecutionStatus, ProjectRepo, RepoRepo, RoleMembershipRepo,
    RoleMembershipStatus, SqliteDb, TaskDispatchOperation, TaskDispatchState, TaskLifecycleRepo,
    TaskLifecycleState, TaskRepo, TaskRepositoryRole, TaskRepositoryWrite, TaskRoleRepo,
    TransitionTaskDispatch, TransitionTaskLifecycle, UpdateExecution, User, UserRepo,
    WorkUnitExecutionRepo, WorkUnitRepo, WorkUnitWorkspaceRepo, WorkspaceRepo, WorkspaceStatus,
};
use events::EventBus;
use serde_json::{json, Value};
use services::task_failure_retry::TaskFailureRetryService;
use services::task_lifecycle::TaskLifecycleService;
use services::{TaskDispatcher, TaskService};
use sha2::{Digest, Sha256};

struct Fixture {
    db: Arc<SqliteDb>,
    event_bus: Arc<EventBus>,
    task_service: Arc<TaskService>,
    task_id: String,
    task_role_id: String,
    coordinator_role_id: String,
    origin_agent_id: String,
    origin_execution_id: String,
    work_unit_id: String,
    _workspace_root: tempfile::TempDir,
}

fn rfc3339_after(seconds: i64) -> String {
    (Utc::now() + ChronoDuration::seconds(seconds)).to_rfc3339()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn event(
    event_type: &str,
    entity_type: &str,
    entity_id: &str,
    task_id: &str,
    actor: &ActorRef,
) -> CreateDomainEvent {
    CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: event_type.to_owned(),
        entity_type: entity_type.to_owned(),
        entity_id: entity_id.to_owned(),
        actor_type: actor.kind().to_string(),
        actor_id: Some(actor.id().to_owned()),
        scope_type: "task".to_owned(),
        scope_id: task_id.to_owned(),
        correlation_id: new_uuid_v4(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some(format!("{event_type}:{entity_id}")),
        payload_json: json!({"task_id": task_id}).to_string(),
        created_at: now_rfc3339(),
    }
}

async fn execution_count(fixture: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM execution WHERE task_id = ?")
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("Execution count loads")
}

async fn child_execution_count(fixture: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM execution WHERE parent_execution_id = ?")
        .bind(&fixture.origin_execution_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("child Execution count loads")
}

async fn latest_child_execution(fixture: &Fixture) -> db::Execution {
    let child_id: String = sqlx::query_scalar(
        "SELECT id FROM execution WHERE parent_execution_id = ?
         ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(&fixture.origin_execution_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("child Execution id loads");
    ExecutionRepo::get_by_id(&*fixture.db, &child_id)
        .await
        .expect("child Execution loads")
        .expect("child Execution exists")
}

async fn harness_session(fixture: &Fixture, session_id: &str) -> db::HarnessSession {
    db::HarnessSessionRepo::get_by_id(&*fixture.db, session_id)
        .await
        .expect("HarnessSession loads")
        .expect("HarnessSession exists")
}

fn same_agent_retry_prompt() -> String {
    "Retry the same WorkUnit using its currently assigned Agent profile after the provider retry deadline. Keep the existing TaskRole and WorkUnit scope. Do not switch to a different Agent.".to_owned()
}

async fn fixture(retry_at: Option<&str>) -> Fixture {
    fixture_with_executor(retry_at, "shell").await
}

async fn fixture_with_executor(retry_at: Option<&str>, executor_type: &str) -> Fixture {
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("SQLite pool creates");
    run_migrations(&pool).await.expect("migrations apply");
    let db = Arc::new(SqliteDb::new(pool));
    let event_bus = Arc::new(EventBus::new(64));
    let now = now_rfc3339();
    let owner_id = new_uuid_v4();
    UserRepo::create_user(
        &*db,
        &User {
            id: owner_id.clone(),
            email: format!("owner-{owner_id}@example.invalid"),
            password_hash: "test-hash".to_owned(),
            display_name: None,
            is_admin: false,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Project owner creates");
    let project_id = new_uuid_v4();
    ProjectRepo::create_with_owner_membership(
        &*db,
        CreateProject {
            id: project_id.clone(),
            name: "Quota availability fixture".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: Some(owner_id.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &new_uuid_v4(),
    )
    .await
    .expect("Project and owner membership create");
    let repo_id = new_uuid_v4();
    RepoRepo::create(
        &*db,
        CreateRepo {
            id: repo_id.clone(),
            project_id: project_id.clone(),
            name: "quota-repo".to_owned(),
            remote_url: "https://example.invalid/quota.git".to_owned(),
            local_path: None,
            work_mode: db::WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Task repository creates");
    let task_id = new_uuid_v4();
    TaskRepo::create(
        &*db,
        CreateTask {
            id: task_id.clone(),
            project_id: project_id.clone(),
            repo_id: Some(repo_id.clone()),
            repositories: vec![TaskRepositoryWrite {
                repo_id: repo_id.clone(),
                role: TaskRepositoryRole::Primary,
            }],
            parent_task_id: None,
            title: "Quota continuation task".to_owned(),
            description: None,
            lifecycle_state: TaskLifecycleState::Active,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Task creates");

    let daemon_id = new_uuid_v4();
    let daemon = db::DaemonRepo::upsert_by_machine_id(
        &*db,
        db::UpsertDaemon {
            id: daemon_id.clone(),
            machine_id: format!("quota-host-{daemon_id}"),
            hostname: "quota-fixture".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            agent_version: Some("fixture".to_owned()),
            labels_json: "{}".to_owned(),
            status: db::DaemonStatus::Online,
            registration_token_hash: None,
            owner_id: Some(owner_id.clone()),
            visibility: "account".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();
    db::DaemonRepo::update_report(
        &*db,
        db::UpdateDaemonReport {
            id: daemon_id.clone(),
            last_report_at: now.clone(),
            status: db::DaemonStatus::Online,
            detected_clis_json: format!(
                r#"[{{"kind":"{executor_type}","availability":"authenticated"}}]"#
            ),
            labels_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();

    let create_agent = |name: &str| CreateAgent {
        id: new_uuid_v4(),
        name: name.to_owned(),
        description: None,
        executor_type: executor_type.to_owned(),
        model: None,
        reasoning_effort: None,
        permission_policy: None,
        prompt_template: None,
        capabilities_json: "[]".to_owned(),
        config_json: "{}".to_owned(),
        credential_ref: None,
        daemon_id: Some(daemon_id.clone()),
        max_concurrent_tasks: 1,
        heartbeat_interval_seconds: 30,
        max_missed_heartbeats: 3,
        status: db::AgentStatus::Idle,
        last_heartbeat_at: None,
        is_default: false,
        paused: false,
        owner_id: Some(owner_id.clone()),
        visibility: "account".to_owned(),
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    let origin = create_agent("Quota origin");
    let origin_agent_id = origin.id.clone();
    AgentRepo::create(&*db, origin)
        .await
        .expect("origin Agent creates");
    let coordinator = create_agent("Quota coordinator");
    let coordinator_agent_id = coordinator.id.clone();
    AgentRepo::create(&*db, coordinator)
        .await
        .expect("coordinator Agent creates");

    let task_role_id = new_uuid_v4();
    TaskRoleRepo::create_with_configuration(
        &*db,
        CreateTaskRole {
            id: task_role_id.clone(),
            task_id: task_id.clone(),
            role: "implementer".to_owned(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        r#"{"schema_version":1,"display_label":null,"capabilities":[],"rework":null}"#,
    )
    .await
    .expect("implementer TaskRole creates");
    let coordinator_role_id = new_uuid_v4();
    TaskRoleRepo::create(
        &*db,
        CreateTaskRole {
            id: coordinator_role_id.clone(),
            task_id: task_id.clone(),
            role: "coordinator".to_owned(),
            coordination_mode: None,
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("coordinator TaskRole creates");
    for (task_role_id, agent_id) in [
        (&task_role_id, &origin_agent_id),
        (&coordinator_role_id, &coordinator_agent_id),
    ] {
        RoleMembershipRepo::add(
            &*db,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id: task_role_id.clone(),
                actor_kind: ActorKind::Agent,
                actor_id: agent_id.clone(),
                status: RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Agent joins its exact TaskRole");
    }

    let owner = ActorRef::Human(owner_id.clone());
    let work_unit_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*db,
        CreateWorkUnit {
            id: work_unit_id.clone(),
            task_id: task_id.clone(),
            parent_work_unit_id: None,
            title: "implement".to_owned(),
            scope: "src/**".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(origin_agent_id.clone())),
            requires_integration: true,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: vec![repo_id.clone()],
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: owner.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.created",
            "work_unit",
            &work_unit_id,
            &task_id,
            &owner,
        ),
    )
    .await
    .expect("WorkUnit and its repository pin create");
    let workspace_root = tempfile::tempdir().expect("workspace root creates");
    let group = WorkspaceRepo::create_group_for_work_unit(
        &*db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            work_unit_id: work_unit_id.clone(),
            root_path: workspace_root
                .path()
                .join(format!("group-{work_unit_id}"))
                .to_string_lossy()
                .into_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("exact WorkUnit WorkspaceGroup creates");
    let workspace_id = new_uuid_v4();
    let base_commit = "0123456789abcdef0123456789abcdef01234567".to_owned();
    let branch = workspace::work_unit_branch_name(&task_id, &work_unit_id, &workspace_id)
        .expect("exact WorkUnit branch derives");
    WorkUnitWorkspaceRepo::create_for_work_unit(
        &*db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: workspace_id.clone(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: workspace_root
                    .path()
                    .join(format!("workspace-{work_unit_id}/{repo_id}"))
                    .to_string_lossy()
                    .into_owned(),
                branch,
                status: WorkspaceStatus::Ready,
                before_sha: Some(base_commit.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: work_unit_id.clone(),
            workspace_group_id: group.id.clone(),
        },
    )
    .await
    .expect("exact WorkUnit repository Workspace creates");

    let envelope = json!({
        "schema_version": 2,
        "fallback_agents": []
    });
    let envelope: services::task_coordination::CoordinationEnvelope =
        serde_json::from_value(envelope).expect("bounded envelope parses");
    let envelope_json = serde_json::to_string(&envelope).expect("canonical envelope serializes");
    let envelope_digest = sha256_hex(envelope_json.as_bytes());
    sqlx::query(
        "UPDATE task_coordination SET mode = 'prepare_and_execute',
            coordinator_task_role_id = ?, coordinator_actor_kind = 'agent',
            coordinator_actor_id = ?, authorization_version = 1,
            envelope_json = ?, envelope_digest = ?, requested_by = ?, team_stale = 0
         WHERE task_id = ?",
    )
    .bind(&coordinator_role_id)
    .bind(&coordinator_agent_id)
    .bind(&envelope_json)
    .bind(&envelope_digest)
    .bind(&owner_id)
    .bind(&task_id)
    .execute(db.pool())
    .await
    .expect("current same-Agent-only coordination installs");

    let origin_execution_id = new_uuid_v4();
    let execution_actor = ActorRef::Agent(origin_agent_id.clone());
    let current_agent = AgentRepo::get_by_id(&*db, &origin_agent_id)
        .await
        .unwrap()
        .unwrap();
    let origin_snapshot = json!({
        "agent_id": current_agent.id, "profile_id": current_agent.profile_id,
        "executor_type": current_agent.executor_type, "resolved_daemon_id": daemon_id,
        "daemon_authority": db::daemon_authority_snapshot(&current_agent, &daemon), "config": {},
        "harness_capabilities": {
            "schema_version": 1,
            "capabilities": {"resume": "native"}
        }
    });

    WorkUnitExecutionRepo::create_for_work_unit(
        &*db,
        CreateWorkUnitExecution {
            execution: CreateExecution {
                id: origin_execution_id.clone(),
                task_id: task_id.clone(),
                agent_id: Some(origin_agent_id.clone()),
                actor_ref: Some(execution_actor.clone()),
                role: "implementer".to_owned(),
                status: ExecutionStatus::Running,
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
                before_sha: Some(base_commit.clone()),
                after_sha: None,
                error: None,
                executor_config_snapshot_json: Some(origin_snapshot.to_string()),
                workspace_id: Some(workspace_id.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: work_unit_id.clone(),
            work_unit_version: 1,
            workspace_leases: vec![CreateWorkspaceLease {
                id: new_uuid_v4(),
                project_id: project_id.clone(),
                task_id: task_id.clone(),
                work_unit_id: Some(work_unit_id.clone()),
                workspace_id: Some(workspace_id.clone()),
                task_version: 1,
                execution_id: origin_execution_id.clone(),
                operation_idempotency_key: format!("workspace-lease:{work_unit_id}"),
                repository_binding_id: repo_id.clone(),
                base_ref: base_commit.clone(),
                role: "worker".to_owned(),
                capabilities_json: "[\"repository_write\"]".to_owned(),
                assigned_principal_type: "agent".to_owned(),
                assigned_principal_id: origin_agent_id.clone(),
                capability_profile_revision: "forge.capability-profile/v1".to_owned(),
                capability_profile_digest:
                    "sha256:eeb061a14ab862e1a7b16989ef637293ba538f46122ff28b30313d330dbae4a8"
                        .to_owned(),
                issuing_principal_type: "system".to_owned(),
                issuing_principal_id: "task-service-scheduler".to_owned(),
                issued_at: now.clone(),
                expires_at: "2099-01-01T00:00:00.000Z".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            }],
        },
        event(
            "execution.started",
            "execution",
            &origin_execution_id,
            &task_id,
            &execution_actor,
        ),
    )
    .await
    .expect("origin Execution admits through the normal WorkUnit contract");

    let routing_retry_at = retry_at.map(Value::from).unwrap_or(Value::Null);
    let mut snapshot = origin_snapshot;
    snapshot["routing"] = json!({
        "disposition": {"failure_class":"executor_unavailable", "retry_at":routing_retry_at},
        "attempts":[{"candidate_key":"origin", "outcome":"usage_exhausted"}]
    });
    let snapshot = snapshot.to_string();
    ExecutionRepo::update(
        &*db,
        UpdateExecution {
            id: origin_execution_id.clone(),
            status: Some(ExecutionStatus::Failed),
            stop_reason: Some(Some(db::StopReason::ExecutorFailed)),
            stopped_by: None,
            resume_policy: None,
            stopped_at: Some(Some(now.clone())),
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: Some(Some(
                "typed executor availability is persisted in routing".to_owned(),
            )),
            executor_config_snapshot_json: Some(Some(snapshot)),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("origin Execution reaches the typed failed state");
    // Mirror terminal runner cleanup without disabling lease admission guards.
    for lease in db::WorkspaceLeaseRepo::list_active_for_work_unit(&*db, &work_unit_id)
        .await
        .expect("terminal execution leases load")
    {
        db::WorkspaceLeaseRepo::revoke(&*db, &lease.id, lease.version, &now)
            .await
            .expect("terminal execution lease revokes");
    }

    let task = TaskRepo::get_by_id(&*db, &task_id, false)
        .await
        .expect("Task loads")
        .expect("Task exists");
    let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*db, &task_id)
        .await
        .expect("TaskLifecycle loads")
        .expect("TaskLifecycle exists");
    let lifecycle_now = db::now_rfc3339();
    TaskLifecycleRepo::transition_task_lifecycle(
        &*db,
        TransitionTaskLifecycle {
            id: db::new_uuid_v4(),
            task_id: task_id.clone(),
            expected_task_version: task.version,
            expected_lifecycle_version: lifecycle.version,
            expected_state: TaskLifecycleState::Active,
            to_state: TaskLifecycleState::Blocked,
            cause_kind: "execution".to_owned(),
            cause_ref: Some(origin_execution_id.clone()),
            reason_kind: Some("executor_unavailable".to_owned()),
            reason_ref: Some(origin_execution_id.clone()),
            gate_evaluation_id: None,
            idempotency_key: "quota-availability-block".to_owned(),
            updated_at: lifecycle_now.clone(),
            event: db::CreateDomainEvent {
                id: db::new_uuid_v4(),
                event_type: "task.lifecycle_changed".to_owned(),
                entity_type: "task".to_owned(),
                entity_id: task_id.clone(),
                actor_type: "system".to_owned(),
                actor_id: None,
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: "quota-availability-block".to_owned(),
                causation_id: Some(origin_execution_id.clone()),
                causation_depth: 1,
                dedupe_key: Some(format!("task-lifecycle:{task_id}:quota-availability-block")),
                payload_json: json!({"task_id":task_id,"to_state":"blocked"}).to_string(),
                created_at: lifecycle_now.clone(),
            },
        },
    )
    .await
    .expect("origin Execution owns the exact availability block");
    TaskLifecycleRepo::transition_task_dispatch(
        &*db,
        TransitionTaskDispatch {
            task_id: task_id.clone(),
            operation: TaskDispatchOperation::Launch,
            state: TaskDispatchState::Running,
            expected_intent_version: 1,
            requested_by_kind: "system".to_owned(),
            requested_by_id: None,
            reason: None,
            idempotency_key: "quota-availability-launch".to_owned(),
            request_digest: sha256_hex(b"quota-availability-launch"),
            receipt_id: db::new_uuid_v4(),
            created_at: lifecycle_now,
        },
    )
    .await
    .expect("Task dispatch resumes for the exact Task");

    let task_service = Arc::new(
        TaskService::new(Arc::clone(&db), Arc::clone(&event_bus))
            .with_workspace_root(workspace_root.path().to_path_buf()),
    );
    Fixture {
        db,
        event_bus,
        task_service,
        task_id,
        task_role_id,
        coordinator_role_id,
        origin_agent_id,
        origin_execution_id,
        work_unit_id,
        _workspace_root: workspace_root,
    }
}

fn dispatcher(fixture: &Fixture) -> TaskDispatcher {
    TaskDispatcher::new(
        Arc::clone(&fixture.db),
        Arc::clone(&fixture.event_bus),
        Arc::clone(&fixture.task_service),
    )
}

async fn lifecycle_reason(
    fixture: &Fixture,
) -> (TaskLifecycleState, Option<String>, Option<String>) {
    let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*fixture.db, &fixture.task_id)
        .await
        .expect("lifecycle loads")
        .expect("lifecycle exists");
    (lifecycle.state, lifecycle.reason_kind, lifecycle.reason_ref)
}

/// Remove only the aggregate lifecycle block so the exact WorkUnit availability
/// evidence is the sole reason a fresh attempt may be withheld.
async fn activate_without_aggregate_block(fixture: &Fixture) {
    let task = TaskRepo::get_by_id(&*fixture.db, &fixture.task_id, false)
        .await
        .expect("Task loads")
        .expect("Task exists");
    let lifecycle = TaskLifecycleRepo::get_task_lifecycle(&*fixture.db, &fixture.task_id)
        .await
        .expect("TaskLifecycle loads")
        .expect("TaskLifecycle exists");
    if lifecycle.state == TaskLifecycleState::Active {
        return;
    }
    let now = now_rfc3339();
    TaskLifecycleRepo::transition_task_lifecycle(
        &*fixture.db,
        TransitionTaskLifecycle {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            expected_task_version: task.version,
            expected_lifecycle_version: lifecycle.version,
            expected_state: lifecycle.state,
            to_state: TaskLifecycleState::Active,
            cause_kind: "system".to_owned(),
            cause_ref: None,
            reason_kind: None,
            reason_ref: None,
            gate_evaluation_id: None,
            idempotency_key: format!("test-activate-without-block:{}", lifecycle.version),
            updated_at: now.clone(),
            event: CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "task.lifecycle_changed".to_owned(),
                entity_type: "task".to_owned(),
                entity_id: fixture.task_id.clone(),
                actor_type: "system".to_owned(),
                actor_id: None,
                scope_type: "task".to_owned(),
                scope_id: fixture.task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: Some(format!(
                    "task-lifecycle:{}:test-activate-without-block:{}",
                    fixture.task_id, lifecycle.version
                )),
                payload_json: json!({
                    "task_id": fixture.task_id,
                    "to_state": "active",
                })
                .to_string(),
                created_at: now,
            },
        },
    )
    .await
    .expect("aggregate lifecycle block clears");
}

#[tokio::test]
async fn typed_executor_unavailable_does_not_consume_the_cognitive_failure_budget() {
    let fixture = fixture(Some(&rfc3339_after(60))).await;
    let retry =
        TaskFailureRetryService::new(Arc::clone(&fixture.db), Arc::clone(&fixture.event_bus));
    let typed_event = DomainEventRepo::append_event(
        &*fixture.db,
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.failed".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: fixture.origin_execution_id.clone(),
            actor_type: "agent".to_owned(),
            actor_id: Some(fixture.origin_agent_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some(format!(
                "typed-availability:{}",
                fixture.origin_execution_id
            )),
            payload_json: json!({"task_id": fixture.task_id}).to_string(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .expect("typed availability event exists");
    assert_eq!(
        retry
            .process_domain_event(&typed_event)
            .await
            .expect("typed availability is not a cognitive failure"),
        0
    );
    let receipts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM task_failure_retry_receipt WHERE task_id = ?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("retry receipt count loads");
    assert_eq!(receipts, 0);

    let ordinary_execution_id = new_uuid_v4();
    let (_, ordinary_event) = ExecutionRepo::create_with_event(
        &*fixture.db,
        CreateExecution {
            id: ordinary_execution_id.clone(),
            task_id: fixture.task_id.clone(),
            agent_id: None,
            actor_ref: None,
            harness_session_id: None,
            role: "implementer".to_owned(),
            status: ExecutionStatus::Failed,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: Some("ordinary cognitive failure".to_owned()),
            executor_config_snapshot_json: None,
            workspace_id: None,
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.failed".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: ordinary_execution_id,
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some(format!("ordinary-failure:{}", fixture.task_id)),
            payload_json: json!({"task_id": fixture.task_id}).to_string(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .expect("ordinary failure and event exist");
    assert_eq!(
        retry
            .process_domain_event(&ordinary_event)
            .await
            .expect("ordinary failure consumes the normal budget"),
        1
    );
    let receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM task_failure_retry_receipt WHERE task_id = ? AND failure_kind = 'execution_failed'",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("retry receipt count loads");
    assert_eq!(receipts, 1, "ordinary cognitive failures keep their budget");
}

#[tokio::test]
async fn future_typed_availability_parks_without_repeating_the_execution() {
    let retry_at = rfc3339_after(600);
    let fixture = fixture(Some(&retry_at)).await;
    let dispatcher = dispatcher(&fixture);
    tokio::time::timeout(StdDuration::from_secs(60), dispatcher.check_once())
        .await
        .expect("dispatcher tick is bounded")
        .expect("dispatcher tick succeeds");
    tokio::time::timeout(StdDuration::from_secs(60), dispatcher.check_once())
        .await
        .expect("second dispatcher tick is bounded")
        .expect("second dispatcher tick succeeds");
    assert_eq!(execution_count(&fixture).await, 1);
    assert_eq!(child_execution_count(&fixture).await, 0);
    let (state, reason_kind, reason_ref) = lifecycle_reason(&fixture).await;
    assert_eq!(state, TaskLifecycleState::Blocked);
    assert_eq!(reason_kind.as_deref(), Some("executor_unavailable"));
    assert_eq!(
        reason_ref.as_deref(),
        Some(fixture.origin_execution_id.as_str())
    );
}

#[tokio::test]
async fn due_typed_availability_resumes_the_exact_same_actor_without_a_fallback_chain() {
    let fixture = fixture(Some(&rfc3339_after(-60))).await;
    // Provider start may fail without a local harness; the assertion is that
    // the exact same-Agent renewal was admitted with current guards intact.
    let _ = tokio::time::timeout(
        StdDuration::from_secs(60),
        dispatcher(&fixture).check_once(),
    )
    .await;
    assert_eq!(
        child_execution_count(&fixture).await,
        1,
        "the due typed deadline starts one same-Agent renewal"
    );
    let child_actor: String = sqlx::query_scalar(
        "SELECT actor_id FROM execution WHERE parent_execution_id = ? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&fixture.origin_execution_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("child Execution actor loads");
    assert_eq!(child_actor, fixture.origin_agent_id);
    assert_eq!(
        TaskRoleRepo::get_by_id(&*fixture.db, &fixture.task_role_id)
            .await
            .expect("TaskRole loads")
            .expect("TaskRole exists")
            .role,
        "implementer"
    );
    assert!(
        TaskRoleRepo::get_by_id(&*fixture.db, &fixture.coordinator_role_id)
            .await
            .expect("coordinator TaskRole loads")
            .is_some()
    );
    let work_unit = db::WorkUnitRepo::get_by_id(&*fixture.db, &fixture.work_unit_id)
        .await
        .expect("WorkUnit loads")
        .expect("WorkUnit exists");
    assert_eq!(
        work_unit.assigned_actor,
        Some(db::ActorRef::Agent(fixture.origin_agent_id.clone()))
    );
}

#[tokio::test]
async fn pending_harness_session_without_native_identity_renews_as_a_fresh_child() {
    let fixture = fixture_with_executor(Some(&rfc3339_after(-60)), "opencode").await;
    let origin = ExecutionRepo::get_by_id(&*fixture.db, &fixture.origin_execution_id)
        .await
        .expect("origin Execution loads")
        .expect("origin Execution exists");
    let parent_session_id = origin
        .harness_session_id
        .clone()
        .expect("the failed typed source records its pre-Start HarnessSession");
    let parent_session = harness_session(&fixture, &parent_session_id).await;
    assert_eq!(parent_session.status, db::HarnessSessionStatus::Pending);
    assert_eq!(parent_session.external_session_id, None);

    let strict = fixture
        .task_service
        .follow_up_execution(
            origin.id.clone(),
            "ordinary follow-up must not inherit a pending session".to_owned(),
            Some(fixture.origin_agent_id.clone()),
            None,
            "ordinary-pending-session".to_owned(),
        )
        .await;
    assert!(
        strict.is_err(),
        "ordinary follow-up keeps rejecting the non-resumable pending session"
    );
    assert_eq!(child_execution_count(&fixture).await, 0);

    let _ = tokio::time::timeout(
        StdDuration::from_secs(60),
        dispatcher(&fixture).check_once(),
    )
    .await;
    assert_eq!(
        child_execution_count(&fixture).await,
        1,
        "the due typed deadline admits exactly one same-Agent child"
    );
    let child = latest_child_execution(&fixture).await;
    assert_eq!(
        child.parent_execution_id.as_deref(),
        Some(origin.id.as_str())
    );
    assert_eq!(
        child.actor_ref(),
        Some(ActorRef::Agent(fixture.origin_agent_id.clone()))
    );
    assert_eq!(child.role, origin.role);
    assert_eq!(child.work_unit_id, origin.work_unit_id);
    assert_eq!(child.work_unit_version, origin.work_unit_version);
    assert_eq!(child.workspace_id, origin.workspace_id);
    assert_eq!(
        child.summary.as_deref(),
        Some(same_agent_retry_prompt().as_str())
    );
    let child_session_id = child
        .harness_session_id
        .clone()
        .expect("a fresh Start materializes a new pending HarnessSession");
    assert_ne!(child_session_id, parent_session_id);
    let child_session = harness_session(&fixture, &child_session_id).await;
    assert_eq!(child_session.status, db::HarnessSessionStatus::Pending);
    assert_eq!(child_session.external_session_id, None);
    assert_eq!(
        child_session.agent_id, fixture.origin_agent_id,
        "the fresh child session preserves the exact Agent identity"
    );

    let origin_after = ExecutionRepo::get_by_id(&*fixture.db, &origin.id)
        .await
        .expect("origin Execution reloads")
        .expect("origin Execution remains historical");
    assert_eq!(origin_after.status, ExecutionStatus::Failed);
    assert_eq!(
        origin_after.harness_session_id.as_deref(),
        Some(parent_session_id.as_str())
    );
    let parent_session_after = harness_session(&fixture, &parent_session_id).await;
    assert_eq!(
        parent_session_after.status,
        db::HarnessSessionStatus::Pending
    );
    assert_eq!(parent_session_after.external_session_id, None);

    let replay = fixture
        .task_service
        .follow_up_execution(
            origin.id.clone(),
            same_agent_retry_prompt(),
            Some(fixture.origin_agent_id.clone()),
            None,
            format!(
                "executor-unavailable-same-agent:{}",
                fixture.origin_execution_id
            ),
        )
        .await
        .expect("the canonical idempotency key replays the admitted child");
    assert!(replay.idempotent_replay);
    assert_eq!(replay.execution.id, child.id);
    assert_eq!(child_execution_count(&fixture).await, 1);
}

#[tokio::test]
async fn resumable_native_session_is_reused_by_the_availability_continuation() {
    let fixture = fixture_with_executor(Some(&rfc3339_after(-60)), "codex").await;
    let origin = ExecutionRepo::get_by_id(&*fixture.db, &fixture.origin_execution_id)
        .await
        .expect("origin Execution loads")
        .expect("origin Execution exists");
    let parent_session_id = origin
        .harness_session_id
        .clone()
        .expect("pre-Start session exists");
    let mut snapshot: Value = serde_json::from_str(
        origin
            .executor_config_snapshot_json
            .as_deref()
            .expect("origin snapshot exists"),
    )
    .expect("origin snapshot is JSON");
    snapshot["routing"]["selected_candidate_key"] = json!("codex:fixture");
    ExecutionRepo::update(
        &*fixture.db,
        UpdateExecution {
            id: origin.id.clone(),
            status: None,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(Some(snapshot.to_string())),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("typed source snapshot records its resolved route");
    ExecutionRepo::record_harness_session_result(
        &*fixture.db,
        &origin.id,
        "native-session-resumable",
        &now_rfc3339(),
    )
    .await
    .expect("the pre-Start session resolves to a native identity");
    let parent_session = harness_session(&fixture, &parent_session_id).await;
    assert_eq!(parent_session.status, db::HarnessSessionStatus::Active);
    assert_eq!(
        parent_session.external_session_id.as_deref(),
        Some("native-session-resumable")
    );

    let _ = tokio::time::timeout(
        StdDuration::from_secs(60),
        dispatcher(&fixture).check_once(),
    )
    .await;
    assert_eq!(child_execution_count(&fixture).await, 1);
    let child = latest_child_execution(&fixture).await;
    assert_eq!(
        child.harness_session_id.as_deref(),
        Some(parent_session_id.as_str()),
        "a compatible native session is reused instead of starting fresh"
    );
    let child_session = harness_session(
        &fixture,
        child
            .harness_session_id
            .as_deref()
            .expect("child inherits its native session"),
    )
    .await;
    assert_eq!(
        child_session.external_session_id.as_deref(),
        Some("native-session-resumable")
    );
}

#[tokio::test]
async fn pending_harness_session_with_a_different_harness_identity_is_not_renewed() {
    let fixture = fixture(Some(&rfc3339_after(-60))).await;
    let origin = ExecutionRepo::get_by_id(&*fixture.db, &fixture.origin_execution_id)
        .await
        .expect("origin Execution loads")
        .expect("origin Execution exists");
    assert!(origin.harness_session_id.is_none());
    let now = now_rfc3339();
    let session = db::HarnessSessionRepo::create(
        &*fixture.db,
        db::CreateHarnessSession {
            id: new_uuid_v4(),
            agent_id: fixture.origin_agent_id.clone(),
            harness_kind: "codex".to_owned(),
            external_session_id: None,
            profile_id: None,
            profile_snapshot_json: origin
                .executor_config_snapshot_json
                .clone()
                .expect("origin snapshot exists"),
            capabilities_snapshot_json: r#"{"schema_version":1,"capabilities":{}}"#.to_owned(),
            workspace_id: origin.workspace_id.clone(),
            status: db::HarnessSessionStatus::Pending,
            predecessor_session_id: None,
            created_at: now.clone(),
            updated_at: now,
            last_activity_at: None,
        },
    )
    .await
    .expect("mismatched pending session persists as fixture evidence");
    sqlx::query("UPDATE execution SET harness_session_id = ? WHERE id = ?")
        .bind(&session.id)
        .bind(&origin.id)
        .execute(fixture.db.pool())
        .await
        .expect("fixture attaches the historical session reference");

    tokio::time::timeout(
        StdDuration::from_secs(60),
        dispatcher(&fixture).check_once(),
    )
    .await
    .expect("dispatcher tick is bounded")
    .expect("dispatcher tick succeeds");
    assert_eq!(
        child_execution_count(&fixture).await,
        0,
        "a session whose harness contradicts the Agent identity is never continued"
    );
    assert_eq!(execution_count(&fixture).await, 1);
}

#[tokio::test]
async fn paused_or_revoked_authority_never_resumes_even_when_retry_at_is_due() {
    let paused = fixture(Some(&rfc3339_after(-60))).await;
    AgentRepo::set_paused(&*paused.db, &paused.origin_agent_id, true)
        .await
        .expect("origin Agent pauses");
    tokio::time::timeout(StdDuration::from_secs(60), dispatcher(&paused).check_once())
        .await
        .expect("dispatcher tick is bounded")
        .expect("dispatcher tick succeeds");
    assert_eq!(child_execution_count(&paused).await, 0);

    let revoked = fixture(Some(&rfc3339_after(-60))).await;
    sqlx::query(
        "UPDATE task_coordination SET revoked_at = ?, revoke_reason = 'test' WHERE task_id = ?",
    )
    .bind(now_rfc3339())
    .bind(&revoked.task_id)
    .execute(revoked.db.pool())
    .await
    .expect("coordination revocation persists");
    tokio::time::timeout(
        StdDuration::from_secs(60),
        dispatcher(&revoked).check_once(),
    )
    .await
    .expect("dispatcher tick is bounded")
    .expect("dispatcher tick succeeds");
    assert_eq!(child_execution_count(&revoked).await, 0);
}

#[tokio::test]
async fn missing_retry_at_fails_closed_without_a_repeated_execution() {
    let fixture = fixture(None).await;
    let dispatcher = dispatcher(&fixture);
    tokio::time::timeout(StdDuration::from_secs(60), dispatcher.check_once())
        .await
        .expect("dispatcher tick is bounded")
        .expect("dispatcher tick succeeds");
    tokio::time::timeout(StdDuration::from_secs(60), dispatcher.check_once())
        .await
        .expect("second dispatcher tick is bounded")
        .expect("second dispatcher tick succeeds");
    assert_eq!(execution_count(&fixture).await, 1);
    assert_eq!(child_execution_count(&fixture).await, 0);
    let payload: String = sqlx::query_scalar(
        "SELECT payload_json FROM domain_event
         WHERE dedupe_key = ?",
    )
    .bind(format!(
        "task.work_unit_fallback:{}",
        fixture.origin_execution_id
    ))
    .fetch_one(fixture.db.pool())
    .await
    .expect("fail-closed fallback event exists");
    let payload: Value = serde_json::from_str(&payload).expect("event payload is JSON");
    assert_eq!(payload["reason"], "chain_exhausted");
}

#[tokio::test]
async fn active_task_future_availability_never_admits_a_fresh_execution() {
    let retry_at = rfc3339_after(600);
    let fixture = fixture(Some(&retry_at)).await;
    activate_without_aggregate_block(&fixture).await;
    let dispatcher = dispatcher(&fixture);
    for _ in 0..2 {
        tokio::time::timeout(StdDuration::from_secs(60), dispatcher.check_once())
            .await
            .expect("dispatcher tick is bounded")
            .expect("dispatcher tick succeeds");
    }
    assert_eq!(execution_count(&fixture).await, 1);
    assert_eq!(child_execution_count(&fixture).await, 0);

    let preflight =
        TaskLifecycleService::new(Arc::clone(&fixture.db), Arc::clone(&fixture.event_bus))
            .launch_preflight(&fixture.task_id)
            .await
            .expect("preflight loads");
    let unit = preflight
        .work_units
        .iter()
        .find(|unit| unit.work_unit_id == fixture.work_unit_id)
        .expect("exact WorkUnit appears in preflight");
    assert_eq!(unit.state, "waiting_dependency");
    assert!(!unit.readiness.runnable);
    assert!(unit
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("unavailable until")));
    let work_unit = WorkUnitRepo::get_by_id(&*fixture.db, &fixture.work_unit_id)
        .await
        .unwrap()
        .unwrap();
    let admission = fixture
        .task_service
        .launch_work_unit_execution(
            &work_unit.id,
            work_unit.version,
            "Try the exact waiting work".to_owned(),
            Vec::new(),
            None,
        )
        .await;
    assert!(matches!(admission,
        Err(services::ServiceError::Conflict(message)) if message.contains("executor is unavailable until")));
    assert_eq!(execution_count(&fixture).await, 1);
}

#[tokio::test]
async fn active_task_due_availability_renews_the_same_actor_once() {
    let fixture = fixture(Some(&rfc3339_after(-60))).await;
    activate_without_aggregate_block(&fixture).await;
    tokio::time::timeout(
        StdDuration::from_secs(60),
        dispatcher(&fixture).check_once(),
    )
    .await
    .expect("dispatcher tick is bounded")
    .expect("dispatcher tick succeeds");
    assert_eq!(
        child_execution_count(&fixture).await,
        1,
        "the due typed deadline starts one same-Agent follow-up"
    );
    let child: (String, Option<String>) = sqlx::query_as(
        "SELECT actor_id, parent_execution_id FROM execution
         WHERE parent_execution_id = ? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&fixture.origin_execution_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("child Execution loads");
    assert_eq!(child.0, fixture.origin_agent_id);
    assert_eq!(
        child.1.as_deref(),
        Some(fixture.origin_execution_id.as_str())
    );
}

#[tokio::test]
async fn active_task_due_availability_respects_paused_and_revoked_authority() {
    let paused = fixture(Some(&rfc3339_after(-60))).await;
    activate_without_aggregate_block(&paused).await;
    AgentRepo::set_paused(&*paused.db, &paused.origin_agent_id, true)
        .await
        .expect("origin Agent pauses");
    tokio::time::timeout(StdDuration::from_secs(60), dispatcher(&paused).check_once())
        .await
        .expect("dispatcher tick is bounded")
        .expect("dispatcher tick succeeds");
    assert_eq!(child_execution_count(&paused).await, 0);

    let revoked = fixture(Some(&rfc3339_after(-60))).await;
    activate_without_aggregate_block(&revoked).await;
    sqlx::query(
        "UPDATE task_coordination SET revoked_at = ?, revoke_reason = 'test' WHERE task_id = ?",
    )
    .bind(now_rfc3339())
    .bind(&revoked.task_id)
    .execute(revoked.db.pool())
    .await
    .expect("coordination revocation persists");
    tokio::time::timeout(
        StdDuration::from_secs(60),
        dispatcher(&revoked).check_once(),
    )
    .await
    .expect("dispatcher tick is bounded")
    .expect("dispatcher tick succeeds");
    assert_eq!(child_execution_count(&revoked).await, 0);
}

#[tokio::test]
async fn explicit_follow_up_recovers_unknown_availability_without_resetting_history() {
    for retry_at in [None, Some("invalid-deadline")] {
        let fixture = fixture(retry_at).await;
        let key = format!("operator-retry:{}", fixture.origin_execution_id);
        let message = "Explicitly retry this exact same-Agent WorkUnit".to_owned();
        let launch = fixture
            .task_service
            .follow_up_execution(
                fixture.origin_execution_id.clone(),
                message.clone(),
                Some(fixture.origin_agent_id.clone()),
                None,
                key.clone(),
            )
            .await
            .expect("explicit exact follow-up admits despite unknown automatic deadline");
        assert!(!launch.idempotent_replay);
        assert_eq!(
            launch.execution.actor_ref(),
            Some(ActorRef::Agent(fixture.origin_agent_id.clone()))
        );
        assert_eq!(
            launch.execution.parent_execution_id.as_deref(),
            Some(fixture.origin_execution_id.as_str())
        );
        let replay = fixture
            .task_service
            .follow_up_execution(
                fixture.origin_execution_id.clone(),
                message,
                Some(fixture.origin_agent_id.clone()),
                None,
                key,
            )
            .await
            .expect("same explicit request replays");
        assert!(replay.idempotent_replay);
        assert_eq!(replay.execution.id, launch.execution.id);
        assert_eq!(child_execution_count(&fixture).await, 1);
        let origin = ExecutionRepo::get_by_id(&*fixture.db, &fixture.origin_execution_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(origin.status, ExecutionStatus::Failed);
        assert_eq!(execution_count(&fixture).await, 2);
    }
}

#[tokio::test]
async fn active_task_due_availability_never_replays_an_uncertain_provider_start() {
    let fixture = fixture_with_executor(Some(&rfc3339_after(-60)), "opencode").await;
    let origin = ExecutionRepo::get_by_id(&*fixture.db, &fixture.origin_execution_id)
        .await
        .expect("origin Execution loads")
        .expect("origin Execution exists");
    assert!(origin.harness_session_id.is_some());
    assert_eq!(
        harness_session(
            &fixture,
            origin
                .harness_session_id
                .as_deref()
                .expect("pending parent session exists")
        )
        .await
        .external_session_id,
        None
    );
    activate_without_aggregate_block(&fixture).await;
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
    .expect("exact uncertain provider Start is recorded");
    dispatcher(&fixture)
        .check_once()
        .await
        .expect("dispatcher checks safely");
    assert_eq!(child_execution_count(&fixture).await, 0);
    assert_eq!(execution_count(&fixture).await, 1);
}

#[path = "quota_availability/operator_cases.rs"]
mod operator_cases;

#[tokio::test]
async fn fresh_availability_session_retains_the_exact_rendered_review_contract() {
    let fixture = fixture_with_executor(Some(&rfc3339_after(-60)), "codex").await;
    let original_prompt = "Review only the exact pinned range. Do not edit repositories.\nReturn the required FORGE_RESULT schema with the immutable review subject.";
    sqlx::query("UPDATE execution SET prompt=? WHERE id=?")
        .bind(original_prompt)
        .bind(&fixture.origin_execution_id)
        .execute(fixture.db.pool())
        .await
        .unwrap();
    dispatcher(&fixture)
        .check_once()
        .await
        .expect("dispatcher checks safely");
    let child = latest_child_execution(&fixture).await;
    assert_eq!(child.summary.as_deref(), Some(original_prompt));
    let parent = ExecutionRepo::get_by_id(&*fixture.db, &fixture.origin_execution_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(parent.prompt.as_deref(), Some(original_prompt));
    assert_ne!(child.harness_session_id, parent.harness_session_id);
}
