//! Exact plan-checkpoint dependency barrier contracts.
//! Touched invariants: INV-016, INV-017, INV-018, INV-030, and INV-038.
//!
//! The fixture uses the public database contracts and keeps every historical
//! guard installed. Only the barrier's own admission/provider-start rejection is
//! asserted through the normal WorkUnit Execution and Provider Start contracts.

use std::{path::PathBuf, sync::Arc};

use db::{
    create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations, ActivateReviewCheckpoint,
    ActorKind, ActorRef, AddWorkUnitDependency, AgentRepo, AgentStatus, ArtifactKind,
    ArtifactStorageKind, CoordinationMode, CreateAgent, CreateArtifact, CreateDomainEvent,
    CreateExecution, CreateProject, CreateRepo, CreateRoleMembership, CreateTask, CreateTaskRole,
    CreateWorkUnit, CreateWorkUnitExecution, CreateWorkUnitIntegration, CreateWorkUnitWorkspace,
    CreateWorkspace, CreateWorkspaceGroup, CreateWorkspaceLease, DaemonRepo, DaemonStatus,
    ExecutionRepo, ExecutionStatus, IngestRangeReport, ProjectRepo, RepoRepo, ReviewBaseSource,
    ReviewCheckpoint, ReviewCheckpointReason, ReviewCheckpointRepo, ReviewCheckpointState,
    ReviewLedgerRepo, ReviewPolicyDocument, ReviewPolicyRepo, ReviewPolicySource, ReviewRange,
    ReviewRangeContributor, ReviewRangeReport, ReviewRangeReportRepo, ReviewRiskClass,
    ReviewSizeThreshold, ReviewTriggerMode, ReviewVerdict, RoleMembershipRepo,
    RoleMembershipStatus, SqliteDb, TaskLifecycleState, TaskRepo, TaskRepositoryRole,
    TaskRepositorySetRepo, TaskRepositoryWrite, TaskReviewBase, TaskRoleRepo, TransitionWorkUnit,
    UpdateDaemonReport, UpsertDaemon, UpsertQueuedReviewCheckpoint, User, UserRepo, WorkMode,
    WorkUnitExecutionRepo, WorkUnitRepo, WorkUnitRepositoryIntegrationRepo, WorkUnitStatus,
    WorkUnitWorkspaceRepo, WorkspaceRepo, WorkspaceStatus, WriteTaskReviewPolicy,
};
use events::EventBus;
use services::{
    review_range::ReviewScheduler, task_lifecycle::TaskLifecycleService, WorkUnitService,
    WorkspaceExecutionLockManager,
};
use sqlx::Row;
use workspace::RepoCacheLockManager;

struct Fixture {
    db: Arc<SqliteDb>,
    task_id: String,
    repo_id: String,
    owner_id: String,
    agent_id: String,
    reviewer_id: String,
    reviewer_role_id: String,
    reviewer_membership_id: String,
    boundary_id: String,
    dependent_id: String,
    independent_id: String,
    boundary_workspace_id: String,
    boundary_branch: String,
    boundary_execution_id: String,
    boundary_head: String,
    boundary_integration_id: String,
    integration_workspace_id: String,
    integration_branch: String,
    plan_artifact_id: String,
    policy_revision: i64,
    repository_set_revision: i64,
}

fn digest(character: char) -> String {
    character.to_string().repeat(64)
}

async fn authorized_agent_execution_snapshot(db: &SqliteDb, agent_id: &str) -> String {
    let agent = AgentRepo::get_by_id(db, agent_id)
        .await
        .expect("Agent loads for authority snapshot")
        .expect("Agent exists for authority snapshot");
    let daemon_id = agent
        .daemon_id
        .as_deref()
        .expect("Agent has its authorized daemon");
    let daemon = DaemonRepo::get_by_id(db, daemon_id)
        .await
        .expect("daemon loads for authority snapshot")
        .expect("daemon exists for authority snapshot");
    let daemon_authority = db::daemon_authority_snapshot(&agent, &daemon);
    serde_json::json!({
        "agent_id": &agent.id,
        "profile_id": &agent.profile_id,
        "executor_type": &agent.executor_type,
        "resolved_daemon_id": &daemon.id,
        "daemon_authority": daemon_authority,
        "config": {}
    })
    .to_string()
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
        correlation_id: entity_id.to_owned(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: None,
        payload_json: "{}".to_owned(),
        created_at: now_rfc3339(),
    }
}

fn policy_document(risk_class: ReviewRiskClass) -> ReviewPolicyDocument {
    ReviewPolicyDocument {
        schema_version: 1,
        risk_class,
        coverage_required: risk_class != ReviewRiskClass::R0,
        trigger_mode: ReviewTriggerMode::Auto,
        reviewer_role: "reviewer".to_owned(),
        required_reviewers: 1,
        require_human: false,
        size_threshold: ReviewSizeThreshold {
            changed_lines: 800,
            changed_files: 25,
        },
        coordinator_may_request: true,
        max_checkpoints_per_repo: 12,
    }
}

async fn fixture_with(
    risk_class: ReviewRiskClass,
    repo_local_path: Option<PathBuf>,
    base_commit: &str,
    boundary_head: &str,
) -> Fixture {
    fixture_with_boundary_outcome(
        risk_class,
        repo_local_path,
        base_commit,
        boundary_head,
        db::WorkUnitRepositoryIntegrationOutcome::Success,
    )
    .await
}

async fn fixture_with_boundary_outcome(
    risk_class: ReviewRiskClass,
    repo_local_path: Option<PathBuf>,
    base_commit: &str,
    boundary_head: &str,
    boundary_outcome: db::WorkUnitRepositoryIntegrationOutcome,
) -> Fixture {
    let base_commit = base_commit.to_owned();
    let boundary_head = boundary_head.to_owned();
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations(&pool).await.expect("migrations run");
    let db = Arc::new(SqliteDb::new(pool));
    let now = now_rfc3339();
    let owner_id = new_uuid_v4();
    UserRepo::create_user(
        &*db,
        &User {
            id: owner_id.clone(),
            email: format!("{owner_id}@example.invalid"),
            password_hash: "unused".to_owned(),
            display_name: Some("Barrier owner".to_owned()),
            is_admin: false,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("owner inserts");
    let daemon_id = new_uuid_v4();
    DaemonRepo::upsert_by_machine_id(
        &*db,
        UpsertDaemon {
            id: daemon_id.clone(),
            machine_id: format!("machine-{daemon_id}"),
            hostname: "barrier-host".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            agent_version: Some("fixture".to_owned()),
            labels_json: "{}".to_owned(),
            status: DaemonStatus::Online,
            registration_token_hash: None,
            owner_id: Some(owner_id.clone()),
            visibility: "account".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("daemon inserts");
    DaemonRepo::update_report(
        &*db,
        UpdateDaemonReport {
            id: daemon_id.clone(),
            last_report_at: now.clone(),
            status: DaemonStatus::Online,
            detected_clis_json: r#"[{"kind":"shell","availability":"authenticated"}]"#.to_owned(),
            labels_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("daemon reports authenticated shell");
    let project_id = new_uuid_v4();
    let owner_membership_id = new_uuid_v4();
    ProjectRepo::create_with_owner_membership(
        &*db,
        CreateProject {
            id: project_id.clone(),
            name: "Barrier".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: Some(owner_id.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &owner_membership_id,
    )
    .await
    .expect("project inserts");
    let repo_id = new_uuid_v4();
    RepoRepo::create(
        &*db,
        CreateRepo {
            id: repo_id.clone(),
            project_id: project_id.clone(),
            name: "barrier-repo".to_owned(),
            remote_url: "https://example.invalid/barrier.git".to_owned(),
            local_path: repo_local_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("repository inserts");
    let task_id = new_uuid_v4();
    let task = TaskRepo::create(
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
            title: "Exact barrier".to_owned(),
            description: None,
            lifecycle_state: TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Task inserts");
    let agent_id = new_uuid_v4();
    AgentRepo::create(
        &*db,
        CreateAgent {
            id: agent_id.clone(),
            name: "Barrier Agent".to_owned(),
            description: None,
            executor_type: "shell".to_owned(),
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
            status: AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id: Some(owner_id.clone()),
            visibility: "account".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Agent inserts");
    let reviewer_id = new_uuid_v4();
    AgentRepo::create(
        &*db,
        CreateAgent {
            id: reviewer_id.clone(),
            name: "Barrier Reviewer".to_owned(),
            description: None,
            executor_type: "shell".to_owned(),
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: "[]".to_owned(),
            config_json: "{}".to_owned(),
            credential_ref: None,
            daemon_id: Some(daemon_id.clone()),
            max_concurrent_tasks: 2,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id: Some(owner_id.clone()),
            visibility: "account".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("reviewer Agent inserts");
    let implementer_role_id = new_uuid_v4();
    TaskRoleRepo::create_with_configuration(
        &*db,
        CreateTaskRole {
            id: implementer_role_id.clone(),
            task_id: task_id.clone(),
            role: "implementer".to_owned(),
            coordination_mode: Some(CoordinationMode::Independent),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        r#"{"schema_version":1,"display_label":null,"capabilities":[],"rework":null}"#,
    )
    .await
    .expect("implementer role inserts");
    RoleMembershipRepo::add(
        &*db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: implementer_role_id,
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("implementer membership inserts");
    let reviewer_role_id = new_uuid_v4();
    TaskRoleRepo::create_with_configuration(
        &*db,
        CreateTaskRole {
            id: reviewer_role_id.clone(),
            task_id: task_id.clone(),
            role: "reviewer".to_owned(),
            coordination_mode: Some(CoordinationMode::Independent),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        r#"{"schema_version":1,"display_label":null,"capabilities":["formal_review"],"rework":null}"#,
    )
    .await
    .expect("reviewer role inserts");
    let reviewer_membership_id = new_uuid_v4();
    RoleMembershipRepo::add(
        &*db,
        CreateRoleMembership {
            id: reviewer_membership_id.clone(),
            task_role_id: reviewer_role_id.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: reviewer_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("reviewer membership inserts");
    let owner = ActorRef::Human(owner_id.clone());
    let boundary_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*db,
        CreateWorkUnit {
            id: boundary_id.clone(),
            task_id: task_id.clone(),
            parent_work_unit_id: None,
            title: "Boundary".to_owned(),
            scope: "Create the exact integrated boundary".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(agent_id.clone())),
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
            &boundary_id,
            &task_id,
            &owner,
        ),
    )
    .await
    .expect("boundary WorkUnit inserts");
    let dependent_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*db,
        CreateWorkUnit {
            id: dependent_id.clone(),
            task_id: task_id.clone(),
            parent_work_unit_id: None,
            title: "Dependent".to_owned(),
            scope: "Consume the reviewed boundary".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(agent_id.clone())),
            requires_integration: false,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: Vec::new(),
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: owner.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.created",
            "work_unit",
            &dependent_id,
            &task_id,
            &owner,
        ),
    )
    .await
    .expect("dependent WorkUnit inserts");
    let independent_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*db,
        CreateWorkUnit {
            id: independent_id.clone(),
            task_id: task_id.clone(),
            parent_work_unit_id: None,
            title: "Independent".to_owned(),
            scope: "Independent parallel work".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(agent_id.clone())),
            requires_integration: false,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: Vec::new(),
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: owner.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.created",
            "work_unit",
            &independent_id,
            &task_id,
            &owner,
        ),
    )
    .await
    .expect("independent WorkUnit inserts");
    WorkUnitRepo::add_dependency(
        &*db,
        AddWorkUnitDependency {
            work_unit_id: dependent_id.clone(),
            depends_on_work_unit_id: boundary_id.clone(),
            expected_version: 1,
            created_by: owner.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.dependency_added",
            "work_unit",
            &dependent_id,
            &task_id,
            &owner,
        ),
    )
    .await
    .expect("dependency inserts");
    let repository_set_revision =
        TaskRepositorySetRepo::get_for_work_unit(&*db, &boundary_id, &task_id)
            .await
            .expect("boundary repository pin")
            .expect("boundary repository pin exists")
            .revision;
    let boundary_group = WorkspaceRepo::create_group_for_work_unit(
        &*db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            work_unit_id: boundary_id.clone(),
            root_path: format!("/tmp/forge-review-barrier/{boundary_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("boundary WorkspaceGroup creates");
    let boundary_branch = format!("agent/{task_id}-{boundary_id}");
    let boundary_workspace_id = WorkUnitWorkspaceRepo::create_for_work_unit(
        &*db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: new_uuid_v4(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: format!("/tmp/forge-review-barrier/{boundary_id}/{repo_id}"),
                branch: boundary_branch.clone(),
                status: WorkspaceStatus::Ready,
                before_sha: Some(base_commit.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: boundary_id.clone(),
            workspace_group_id: boundary_group.id,
        },
    )
    .await
    .expect("boundary Workspace creates")
    .id;
    let boundary_execution_id = new_uuid_v4();
    WorkUnitExecutionRepo::create_for_work_unit(
        &*db,
        CreateWorkUnitExecution {
            execution: CreateExecution {
                id: boundary_execution_id.clone(),
                task_id: task_id.clone(),
                agent_id: Some(agent_id.clone()),
                actor_ref: Some(ActorRef::Agent(agent_id.clone())),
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
                executor_config_snapshot_json: Some(
                    authorized_agent_execution_snapshot(&db, &agent_id).await,
                ),
                workspace_id: Some(boundary_workspace_id.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: boundary_id.clone(),
            work_unit_version: 1,
            workspace_leases: vec![CreateWorkspaceLease {
                id: new_uuid_v4(),
                project_id: task.project_id.clone(),
                task_id: task_id.clone(),
                work_unit_id: Some(boundary_id.clone()),
                workspace_id: Some(boundary_workspace_id.clone()),
                task_version: task.version,
                execution_id: boundary_execution_id.clone(),
                operation_idempotency_key: format!("workspace-lease:{boundary_id}"),
                repository_binding_id: repo_id.clone(),
                base_ref: base_commit.clone(),
                role: "worker".to_owned(),
                capabilities_json: "[\"repository_write\"]".to_owned(),
                assigned_principal_type: "agent".to_owned(),
                assigned_principal_id: agent_id.clone(),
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
            &boundary_execution_id,
            &task_id,
            &ActorRef::Agent(agent_id.clone()),
        ),
    )
    .await
    .expect("boundary Execution admits through the normal contract");
    ExecutionRepo::record_repository_results(
        &*db,
        &boundary_execution_id,
        &[db::ExecutionRepositoryResult {
            execution_id: boundary_execution_id.clone(),
            task_id: task_id.clone(),
            repo_id: repo_id.clone(),
            workspace_id: boundary_workspace_id.clone(),
            before_sha: Some(base_commit.clone()),
            after_sha: Some(boundary_head.clone()),
            snapshot_digest: None,
            created_at: now.clone(),
        }],
    )
    .await
    .expect("boundary repository result records");
    ExecutionRepo::update(
        &*db,
        db::UpdateExecution {
            id: boundary_execution_id.clone(),
            status: Some(ExecutionStatus::Completed),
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
            after_sha: Some(Some(boundary_head.clone())),
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("boundary Execution completes");
    WorkUnitRepo::transition(
        &*db,
        TransitionWorkUnit {
            id: boundary_id.clone(),
            expected_version: 1,
            status: WorkUnitStatus::Completed,
            updated_at: now.clone(),
            reviewed_result: None,
        },
        event(
            "work_unit.completed",
            "work_unit",
            &boundary_id,
            &task_id,
            &owner,
        ),
    )
    .await
    .expect("boundary WorkUnit completes with exact result");
    let integration_workspace = WorkspaceRepo::create(
        &*db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            repo_id: repo_id.clone(),
            worktree_path: format!("/tmp/forge-review-barrier/integration/{task_id}"),
            branch: "integration/main".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some(base_commit.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("integration Workspace creates");
    let parent_integration = WorkUnitRepo::begin_integration(
        &*db,
        CreateWorkUnitIntegration {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            work_unit_id: boundary_id.clone(),
            execution_id: boundary_execution_id.clone(),
            source_workspace_id: boundary_workspace_id.clone(),
            source_branch: boundary_branch.clone(),
            source_sha: boundary_head.clone(),
            target_workspace_id: integration_workspace.id.clone(),
            target_branch: integration_workspace.branch.clone(),
            target_before_sha: base_commit.clone(),
            operation_idempotency_key: format!("boundary-integration:{task_id}"),
            started_at: now.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.integration_started",
            "work_unit",
            &boundary_id,
            &task_id,
            &owner,
        ),
    )
    .await
    .expect("boundary integration parent begins");
    let child_integration = WorkUnitRepositoryIntegrationRepo::create(
        &*db,
        db::CreateWorkUnitRepositoryIntegration {
            id: new_uuid_v4(),
            work_unit_integration_id: parent_integration.record.id.clone(),
            task_id: task_id.clone(),
            work_unit_id: boundary_id.clone(),
            execution_id: boundary_execution_id.clone(),
            repository_set_revision,
            repo_id: repo_id.clone(),
            source_workspace_id: boundary_workspace_id.clone(),
            source_branch: boundary_branch.clone(),
            source_sha: boundary_head.clone(),
            target_workspace_id: integration_workspace.id.clone(),
            target_branch: integration_workspace.branch.clone(),
            target_before_sha: base_commit.clone(),
            started_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("boundary repository integration begins");
    let child_integration = WorkUnitRepositoryIntegrationRepo::transition(
        &*db,
        &child_integration.id,
        child_integration.version,
        boundary_outcome,
        Some(&boundary_head),
        None,
        Some(&now),
        &now,
    )
    .await
    .expect("boundary repository integration transitions");
    WorkUnitRepo::record_integration(
        &*db,
        db::RecordWorkUnitIntegration {
            id: parent_integration.record.id.clone(),
            expected_version: parent_integration.record.version,
            outcome: db::WorkUnitIntegrationOutcome::Success,
            target_after_sha: Some(boundary_head.clone()),
            conflict_metadata_json: None,
            finished_at: now.clone(),
            updated_at: now.clone(),
        },
        event(
            "work_unit.integration_succeeded",
            "work_unit",
            &boundary_id,
            &task_id,
            &owner,
        ),
    )
    .await
    .expect("boundary integration succeeds");
    let policy_revision = ReviewPolicyRepo::write_task_review_policy(
        &*db,
        WriteTaskReviewPolicy {
            task_id: task_id.clone(),
            expected_revision: ReviewPolicyRepo::get_current_task_review_policy(&*db, &task_id)
                .await
                .expect("current review policy reads")
                .map(|policy| policy.revision),
            policy: policy_document(risk_class),
            digest: digest('f'),
            source: ReviewPolicySource::Owner,
            created_by_user_id: owner_id.clone(),
            gate_revisions: Vec::new(),
            initial_bases: vec![TaskReviewBase {
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                revision: 1,
                base_commit: base_commit.clone(),
                base_tree: "base-tree".to_owned(),
                source: ReviewBaseSource::FirstIntegration,
                decision_id: None,
                pinned_at: now.clone(),
            }],
            events: Vec::new(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("review policy and base insert")
    .revision;
    let plan_artifact_id = new_uuid_v4();
    let mut plan_tx = db.pool().begin().await.expect("plan artifact transaction");
    sqlx::query(
        "INSERT INTO artifact_execution_producer (artifact_id, execution_id, task_id)
         VALUES (?, ?, ?)",
    )
    .bind(&plan_artifact_id)
    .bind(&boundary_execution_id)
    .bind(&task_id)
    .execute(&mut *plan_tx)
    .await
    .expect("plan artifact producer inserts");
    sqlx::query(
        "INSERT INTO artifact (
            id, task_id, kind, storage_kind, content, content_ref, metadata_json, digest, created_at
         ) VALUES (?, ?, 'work_unit_plan', 'inline', '{}', NULL, '{}', ?, ?)",
    )
    .bind(&plan_artifact_id)
    .bind(&task_id)
    .bind(digest('a'))
    .bind(&now)
    .execute(&mut *plan_tx)
    .await
    .expect("plan artifact inserts");
    plan_tx
        .commit()
        .await
        .expect("plan artifact transaction commits");
    sqlx::query(
        "INSERT INTO review_plan_checkpoint (
            task_id, plan_artifact_id, plan_key, work_unit_ids_json,
            repository_ids_json, reason, state, created_at, superseded_at
         ) VALUES (?, ?, 'after-boundary', ?, ?, 'Boundary before dependent work', 'active', ?, NULL)",
    )
    .bind(&task_id)
    .bind(&plan_artifact_id)
    .bind(serde_json::to_string(&[&boundary_id]).expect("boundary ids"))
    .bind(serde_json::to_string(&[&repo_id]).expect("repository ids"))
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("plan checkpoint inserts");

    Fixture {
        db,
        task_id,
        repo_id,
        owner_id,
        agent_id,
        reviewer_id,
        reviewer_role_id,
        reviewer_membership_id,
        boundary_id,
        dependent_id,
        independent_id,
        boundary_workspace_id,
        boundary_branch,
        boundary_execution_id,
        boundary_head,
        boundary_integration_id: child_integration.id,
        integration_workspace_id: integration_workspace.id,
        integration_branch: integration_workspace.branch,
        plan_artifact_id,
        policy_revision,
        repository_set_revision,
    }
}

async fn fixture_with_risk(risk_class: ReviewRiskClass) -> Fixture {
    fixture_with(risk_class, None, "base-sha", "boundary-head-sha").await
}

async fn seed_fixture() -> Fixture {
    fixture_with_risk(ReviewRiskClass::R2).await
}

async fn run_task_dispatch(fixture: &Fixture) {
    db::TaskLifecycleRepo::transition_task_dispatch(
        &*fixture.db,
        db::TransitionTaskDispatch {
            task_id: fixture.task_id.clone(),
            operation: db::TaskDispatchOperation::Launch,
            state: db::TaskDispatchState::Running,
            expected_intent_version: 1,
            requested_by_kind: "system".to_owned(),
            requested_by_id: None,
            reason: None,
            idempotency_key: format!("boundary-launch:{}", fixture.task_id),
            request_digest: digest('d'),
            receipt_id: new_uuid_v4(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .expect("Task dispatch runs");
}

fn service(fixture: &Fixture) -> TaskLifecycleService {
    TaskLifecycleService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(32)))
}

fn work_unit_service(fixture: &Fixture) -> WorkUnitService {
    WorkUnitService::new(
        Arc::clone(&fixture.db),
        Arc::new(EventBus::new(32)),
        std::env::temp_dir().join("forge-review-barrier"),
        Arc::new(RepoCacheLockManager::new()),
        Arc::new(WorkspaceExecutionLockManager::new()),
    )
}

async fn preflight_state(fixture: &Fixture, work_unit_id: &str) -> (String, Option<String>) {
    let preflight = service(fixture)
        .launch_preflight(&fixture.task_id)
        .await
        .expect("preflight succeeds");
    let unit = preflight
        .work_units
        .iter()
        .find(|unit| unit.work_unit_id == work_unit_id)
        .expect("fixture WorkUnit appears in preflight");
    (unit.state.clone(), unit.reason.clone())
}

async fn coverage_revision(fixture: &Fixture) -> i64 {
    ReviewLedgerRepo::load_review_coverage_rows(&*fixture.db, &fixture.task_id, &fixture.repo_id)
        .await
        .expect("coverage rows")
        .state_revision
}

async fn publish_review(
    fixture: &Fixture,
    base_commit: &str,
    head_commit: &str,
    integration_id: &str,
    verdict: ReviewVerdict,
) -> String {
    let now = now_rfc3339();
    let policy = ReviewPolicyRepo::get_current_task_review_policy(&*fixture.db, &fixture.task_id)
        .await
        .expect("current policy")
        .expect("policy exists");
    let existing_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM review_checkpoint
         WHERE task_id = ? AND repo_id = ? AND head_commit = ?
           AND state IN ('pending', 'in_review')
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(head_commit)
    .fetch_optional(fixture.db.pool())
    .await
    .expect("existing review checkpoint lookup");
    let (checkpoint, range_id, review_unit_id, range_digest) = if let Some(checkpoint_id) =
        existing_id
    {
        let checkpoint = ReviewCheckpointRepo::get_review_checkpoint(&*fixture.db, &checkpoint_id)
            .await
            .expect("existing checkpoint loads")
            .expect("existing checkpoint exists");
        let range_id = checkpoint
            .range_id
            .clone()
            .expect("existing checkpoint has its frozen range");
        let review_unit_id: String = sqlx::query_scalar(
            "SELECT review_work_unit_id FROM work_unit_review_range WHERE checkpoint_id = ?",
        )
        .bind(&checkpoint.id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("existing checkpoint review unit");
        let range = ReviewCheckpointRepo::get_review_range(&*fixture.db, &range_id)
            .await
            .expect("existing review range loads")
            .expect("existing review range exists");
        (checkpoint, range_id, review_unit_id, range.range_digest)
    } else {
        let checkpoint = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
            &*fixture.db,
            UpsertQueuedReviewCheckpoint {
                checkpoint: ReviewCheckpoint {
                    id: new_uuid_v4(),
                    task_id: fixture.task_id.clone(),
                    repo_id: fixture.repo_id.clone(),
                    state: ReviewCheckpointState::Queued,
                    reasons: vec![ReviewCheckpointReason::AfterWorkUnit],
                    attempt: 1,
                    base_commit: None,
                    head_commit: head_commit.to_owned(),
                    range_id: None,
                    policy_revision: policy.revision,
                    blocked_code: None,
                    blocked_detail_json: None,
                    version: 1,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
                request: None,
                supersede: Vec::new(),
                events: Vec::new(),
            },
        )
        .await
        .expect("queued review checkpoint inserts");
        let range_id = new_uuid_v4();
        let review_unit_id = new_uuid_v4();
        let range_digest = digest('1');
        let activation = ActivateReviewCheckpoint {
            checkpoint_id: checkpoint.id.clone(),
            expected_version: checkpoint.version,
            expected_coverage_revision: coverage_revision(fixture).await,
            expected_context_revision: None,
            range: ReviewRange {
                id: range_id.clone(),
                task_id: fixture.task_id.clone(),
                repo_id: fixture.repo_id.clone(),
                repository_set_revision: fixture.repository_set_revision,
                base_commit: base_commit.to_owned(),
                head_commit: head_commit.to_owned(),
                base_tree: "base-tree".to_owned(),
                head_tree: "head-tree".to_owned(),
                range_digest: range_digest.clone(),
                integration_workspace_id: fixture.integration_workspace_id.clone(),
                head_integration_id: integration_id.to_owned(),
                created_at: now.clone(),
            },
            contributors: vec![ReviewRangeContributor {
                id: new_uuid_v4(),
                task_id: fixture.task_id.clone(),
                range_id: range_id.clone(),
                work_unit_id: Some(fixture.boundary_id.clone()),
                execution_id: Some(fixture.boundary_execution_id.clone()),
                attribution_id: None,
                actor: ActorRef::Agent(fixture.agent_id.clone()),
                created_at: now.clone(),
            }],
            work_unit: CreateWorkUnit {
                id: review_unit_id.clone(),
                task_id: fixture.task_id.clone(),
                parent_work_unit_id: None,
                title: "Review exact range".to_owned(),
                scope: "Review the frozen commit range".to_owned(),
                execution_instructions: None,
                role: "reviewer".to_owned(),
                assigned_actor: Some(ActorRef::Agent(fixture.reviewer_id.clone())),
                requires_integration: false,
                provenance: None,
                artifact_input_ids: Vec::new(),
                repository_ids: vec![fixture.repo_id.clone()],
                review_approval_gate_id: None,
                review_approval_line_id: None,
                created_by: ActorRef::Human(fixture.owner_id.clone()),
                created_at: now.clone(),
            },
            review_range: db::WorkUnitReviewRange {
                review_work_unit_id: review_unit_id.clone(),
                task_id: fixture.task_id.clone(),
                checkpoint_id: checkpoint.id.clone(),
                range_id: range_id.clone(),
                repo_id: fixture.repo_id.clone(),
                input_findings: Vec::new(),
                input_findings_digest: digest('2'),
                created_at: now.clone(),
            },
            updated_at: now.clone(),
            events: Vec::new(),
        };
        let checkpoint = ReviewCheckpointRepo::activate_review_checkpoint(&*fixture.db, activation)
            .await
            .expect("review checkpoint activates");
        (checkpoint, range_id, review_unit_id, range_digest)
    };
    let group = WorkspaceRepo::create_group_for_work_unit(
        &*fixture.db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: review_unit_id.clone(),
            root_path: format!("/tmp/forge-review-barrier/review/{review_unit_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("reviewer WorkspaceGroup creates");
    WorkUnitWorkspaceRepo::create_for_work_unit(
        &*fixture.db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: new_uuid_v4(),
                task_id: fixture.task_id.clone(),
                repo_id: fixture.repo_id.clone(),
                worktree_path: format!(
                    "/tmp/forge-review-barrier/review/{review_unit_id}/{}/{}",
                    fixture.repo_id, head_commit
                ),
                branch: format!("review/{review_unit_id}"),
                status: WorkspaceStatus::Ready,
                before_sha: Some(head_commit.to_owned()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: review_unit_id.clone(),
            workspace_group_id: group.id,
        },
    )
    .await
    .expect("reviewer Workspace creates");
    let review_execution_id = new_uuid_v4();
    WorkUnitExecutionRepo::create_for_work_unit(
        &*fixture.db,
        CreateWorkUnitExecution {
            execution: CreateExecution {
                id: review_execution_id.clone(),
                task_id: fixture.task_id.clone(),
                agent_id: Some(fixture.reviewer_id.clone()),
                actor_ref: Some(ActorRef::Agent(fixture.reviewer_id.clone())),
                role: "reviewer".to_owned(),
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
                before_sha: None,
                after_sha: None,
                error: None,
                executor_config_snapshot_json: Some(
                    authorized_agent_execution_snapshot(&fixture.db, &fixture.reviewer_id).await,
                ),
                workspace_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: review_unit_id.clone(),
            work_unit_version: 1,
            workspace_leases: Vec::new(),
        },
        event(
            "execution.started",
            "execution",
            &review_execution_id,
            &fixture.task_id,
            &ActorRef::Agent(fixture.reviewer_id.clone()),
        ),
    )
    .await
    .expect("reviewer Execution admits through the range contract");
    let checkpoint = ReviewCheckpointRepo::get_review_checkpoint(&*fixture.db, &checkpoint.id)
        .await
        .expect("checkpoint reloads after reviewer start")
        .expect("checkpoint exists after reviewer start");
    let report_artifact_id = new_uuid_v4();
    let report_digest = digest('3');
    let verdict_json = verdict.to_string();
    let content = serde_json::json!({
        "schema_version": 2,
        "kind": "review_report",
        "verdict": verdict_json,
        "summary": "fixture report",
        "criteria": [],
        "questions": [],
        "evidence_considered": [],
        "findings": [],
        "resolutions": [],
        "subject": {
            "task_id": fixture.task_id,
            "review_execution_id": review_execution_id,
            "workspace_id": null,
            "base_commit_sha": null,
            "head_commit_sha": null,
            "workspace_snapshot_digest": null,
            "kind": "commit_range",
            "checkpoint_id": checkpoint.id,
            "range": {"id": range_id, "range_digest": range_digest}
        }
    })
    .to_string();
    ReviewRangeReportRepo::ingest_range_review_report(
        &*fixture.db,
        CreateArtifact {
            id: report_artifact_id.clone(),
            task_id: fixture.task_id.clone(),
            kind: ArtifactKind::ReviewReport,
            storage_kind: ArtifactStorageKind::Inline,
            content: Some(content),
            content_ref: None,
            metadata_json: "{}".to_owned(),
            digest: Some(report_digest.clone()),
            producer_execution_id: review_execution_id.clone(),
            created_at: now.clone(),
        },
        Vec::new(),
        Vec::new(),
        event(
            "artifact.created",
            "artifact",
            &report_artifact_id,
            &fixture.task_id,
            &ActorRef::Agent(fixture.reviewer_id.clone()),
        ),
        IngestRangeReport {
            report: ReviewRangeReport {
                report_artifact_id: report_artifact_id.clone(),
                task_id: fixture.task_id.clone(),
                repo_id: fixture.repo_id.clone(),
                range_id,
                checkpoint_id: checkpoint.id.clone(),
                review_work_unit_id: review_unit_id,
                execution_id: review_execution_id,
                actor: ActorRef::Agent(fixture.reviewer_id.clone()),
                verdict,
                report_digest,
                created_at: now.clone(),
            },
            findings: Vec::new(),
            resolutions: Vec::new(),
            expected_checkpoint_version: checkpoint.version,
            next_checkpoint_state: ReviewCheckpointState::Reviewed,
            blocked_code: None,
            events: Vec::new(),
        },
    )
    .await
    .expect("range report ingests");
    let _ = (&fixture.reviewer_role_id, &fixture.reviewer_membership_id);
    report_artifact_id
}

#[allow(clippy::too_many_arguments)]
async fn integrate_work_unit_success(
    fixture: &Fixture,
    work_unit_id: &str,
    execution_id: &str,
    source_workspace_id: &str,
    source_branch: &str,
    source_sha: &str,
    target_before_sha: &str,
    target_after_sha: &str,
    idempotency_key: &str,
) -> String {
    let now = now_rfc3339();
    let owner = ActorRef::Human(fixture.owner_id.clone());
    let parent = WorkUnitRepo::begin_integration(
        &*fixture.db,
        db::CreateWorkUnitIntegration {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.to_owned(),
            execution_id: execution_id.to_owned(),
            source_workspace_id: source_workspace_id.to_owned(),
            source_branch: source_branch.to_owned(),
            source_sha: source_sha.to_owned(),
            target_workspace_id: fixture.integration_workspace_id.clone(),
            target_branch: fixture.integration_branch.clone(),
            target_before_sha: target_before_sha.to_owned(),
            operation_idempotency_key: idempotency_key.to_owned(),
            started_at: now.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.integration_started",
            "work_unit",
            work_unit_id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("later integration parent begins");
    let child = WorkUnitRepositoryIntegrationRepo::create(
        &*fixture.db,
        db::CreateWorkUnitRepositoryIntegration {
            id: new_uuid_v4(),
            work_unit_integration_id: parent.record.id.clone(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.to_owned(),
            execution_id: execution_id.to_owned(),
            repository_set_revision: fixture.repository_set_revision,
            repo_id: fixture.repo_id.clone(),
            source_workspace_id: source_workspace_id.to_owned(),
            source_branch: source_branch.to_owned(),
            source_sha: source_sha.to_owned(),
            target_workspace_id: fixture.integration_workspace_id.clone(),
            target_branch: fixture.integration_branch.clone(),
            target_before_sha: target_before_sha.to_owned(),
            started_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("later repository integration begins");
    let child = WorkUnitRepositoryIntegrationRepo::transition(
        &*fixture.db,
        &child.id,
        child.version,
        db::WorkUnitRepositoryIntegrationOutcome::Success,
        Some(target_after_sha),
        None,
        Some(&now),
        &now,
    )
    .await
    .expect("later repository integration succeeds");
    WorkUnitRepo::record_integration(
        &*fixture.db,
        db::RecordWorkUnitIntegration {
            id: parent.record.id.clone(),
            expected_version: parent.record.version,
            outcome: db::WorkUnitIntegrationOutcome::Success,
            target_after_sha: Some(target_after_sha.to_owned()),
            conflict_metadata_json: None,
            finished_at: now.clone(),
            updated_at: now.clone(),
        },
        event(
            "work_unit.integration_succeeded",
            "work_unit",
            work_unit_id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("later integration succeeds");
    child.id
}

async fn completed_repository_work_unit(
    fixture: &Fixture,
    title: &str,
    before_sha: &str,
    after_sha: &str,
) -> (String, String, String, String) {
    let now = now_rfc3339();
    let owner = ActorRef::Human(fixture.owner_id.clone());
    let task = TaskRepo::get_by_id(&*fixture.db, &fixture.task_id, false)
        .await
        .expect("task loads for later integration")
        .expect("task exists for later integration");
    let work_unit_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*fixture.db,
        CreateWorkUnit {
            id: work_unit_id.clone(),
            task_id: fixture.task_id.clone(),
            parent_work_unit_id: None,
            title: title.to_owned(),
            scope: "Independent later repository work".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(fixture.agent_id.clone())),
            requires_integration: true,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: vec![fixture.repo_id.clone()],
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: owner.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.created",
            "work_unit",
            &work_unit_id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("later WorkUnit inserts");
    let group = WorkspaceRepo::create_group_for_work_unit(
        &*fixture.db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.clone(),
            root_path: format!("/tmp/forge-review-barrier/{work_unit_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("later WorkspaceGroup creates");
    let branch = format!("agent/{}-{work_unit_id}", fixture.task_id);
    let workspace_id = WorkUnitWorkspaceRepo::create_for_work_unit(
        &*fixture.db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: new_uuid_v4(),
                task_id: fixture.task_id.clone(),
                repo_id: fixture.repo_id.clone(),
                worktree_path: format!(
                    "/tmp/forge-review-barrier/{work_unit_id}/{}",
                    fixture.repo_id
                ),
                branch: branch.clone(),
                status: WorkspaceStatus::Ready,
                before_sha: Some(before_sha.to_owned()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: work_unit_id.clone(),
            workspace_group_id: group.id,
        },
    )
    .await
    .expect("later Workspace creates")
    .id;
    let execution_id = new_uuid_v4();
    WorkUnitExecutionRepo::create_for_work_unit(
        &*fixture.db,
        CreateWorkUnitExecution {
            execution: CreateExecution {
                id: execution_id.clone(),
                task_id: fixture.task_id.clone(),
                agent_id: Some(fixture.agent_id.clone()),
                actor_ref: Some(ActorRef::Agent(fixture.agent_id.clone())),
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
                before_sha: Some(before_sha.to_owned()),
                after_sha: None,
                error: None,
                executor_config_snapshot_json: Some(
                    authorized_agent_execution_snapshot(&fixture.db, &fixture.agent_id).await,
                ),
                workspace_id: Some(workspace_id.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: work_unit_id.clone(),
            work_unit_version: 1,
            workspace_leases: vec![CreateWorkspaceLease {
                id: new_uuid_v4(),
                project_id: task.project_id.clone(),
                task_id: fixture.task_id.clone(),
                work_unit_id: Some(work_unit_id.clone()),
                workspace_id: Some(workspace_id.clone()),
                task_version: task.version,
                execution_id: execution_id.clone(),
                operation_idempotency_key: format!("workspace-lease:{work_unit_id}"),
                repository_binding_id: fixture.repo_id.clone(),
                base_ref: before_sha.to_owned(),
                role: "worker".to_owned(),
                capabilities_json: "[\"repository_write\"]".to_owned(),
                assigned_principal_type: "agent".to_owned(),
                assigned_principal_id: fixture.agent_id.clone(),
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
            &execution_id,
            &fixture.task_id,
            &ActorRef::Agent(fixture.agent_id.clone()),
        ),
    )
    .await
    .expect("later Execution admits");
    ExecutionRepo::record_repository_results(
        &*fixture.db,
        &execution_id,
        &[db::ExecutionRepositoryResult {
            execution_id: execution_id.clone(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            workspace_id: workspace_id.clone(),
            before_sha: Some(before_sha.to_owned()),
            after_sha: Some(after_sha.to_owned()),
            snapshot_digest: None,
            created_at: now.clone(),
        }],
    )
    .await
    .expect("later repository result records");
    ExecutionRepo::update(
        &*fixture.db,
        db::UpdateExecution {
            id: execution_id.clone(),
            status: Some(ExecutionStatus::Completed),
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
            after_sha: Some(Some(after_sha.to_owned())),
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("later Execution completes");
    WorkUnitRepo::transition(
        &*fixture.db,
        TransitionWorkUnit {
            id: work_unit_id.clone(),
            expected_version: 1,
            status: WorkUnitStatus::Completed,
            updated_at: now.clone(),
            reviewed_result: None,
        },
        event(
            "work_unit.completed",
            "work_unit",
            &work_unit_id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("later WorkUnit completes");
    (work_unit_id, execution_id, workspace_id, branch)
}

async fn try_start(fixture: &Fixture, work_unit_id: &str) -> db::Result<()> {
    let work_unit = WorkUnitRepo::get_by_id(&*fixture.db, work_unit_id)
        .await?
        .ok_or(db::DbError::NotFound)?;
    let now = now_rfc3339();
    WorkUnitExecutionRepo::create_for_work_unit(
        &*fixture.db,
        CreateWorkUnitExecution {
            execution: CreateExecution {
                id: new_uuid_v4(),
                task_id: fixture.task_id.clone(),
                agent_id: Some(fixture.agent_id.clone()),
                actor_ref: Some(ActorRef::Agent(fixture.agent_id.clone())),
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
                before_sha: None,
                after_sha: None,
                error: None,
                executor_config_snapshot_json: Some(
                    authorized_agent_execution_snapshot(&fixture.db, &fixture.agent_id).await,
                ),
                workspace_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: work_unit_id.to_owned(),
            work_unit_version: work_unit.version,
            workspace_leases: Vec::new(),
        },
        event(
            "execution.started",
            "execution",
            &new_uuid_v4(),
            &fixture.task_id,
            &ActorRef::Agent(fixture.agent_id.clone()),
        ),
    )
    .await
    .map(|_| ())
}

#[tokio::test]
async fn integrated_boundary_without_review_blocks_only_dependent_work() {
    let fixture = seed_fixture().await;
    let (dependent_state, dependent_reason) =
        preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(dependent_state, "awaiting_review_checkpoint");
    assert!(dependent_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("after-boundary")));
    let (independent_state, _) = preflight_state(&fixture, &fixture.independent_id).await;
    assert_eq!(independent_state, "ready");

    let error = try_start(&fixture, &fixture.dependent_id)
        .await
        .expect_err("direct admission must not bypass the missing review");
    assert!(matches!(error, db::DbError::DependencyGate), "{error:?}");
    let executions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM execution WHERE work_unit_id = ? AND status = 'running'",
    )
    .bind(&fixture.dependent_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("execution count");
    assert_eq!(executions, 0);
}

#[tokio::test]
async fn exact_current_pass_releases_the_dependent_work_unit() {
    let fixture = seed_fixture().await;
    publish_review(
        &fixture,
        "base-sha",
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::Pass,
    )
    .await;

    let (state, reason) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "ready", "{reason:?}");
    try_start(&fixture, &fixture.dependent_id)
        .await
        .expect("exact current pass admits the dependent Execution");
}

#[tokio::test]
async fn request_changes_or_a_later_attempt_keeps_the_barrier_closed() {
    let fixture = seed_fixture().await;
    publish_review(
        &fixture,
        "base-sha",
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::RequestChanges,
    )
    .await;
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "awaiting_review_checkpoint");
    try_start(&fixture, &fixture.dependent_id)
        .await
        .expect_err("request_changes must not release dependent work");

    let refreshed = seed_fixture().await;
    publish_review(
        &refreshed,
        "base-sha",
        &refreshed.boundary_head,
        &refreshed.boundary_integration_id,
        ReviewVerdict::Pass,
    )
    .await;
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO review_checkpoint (
            id, task_id, repo_id, state, reasons_json, attempt, base_commit, head_commit,
            range_id, policy_revision, blocked_code, blocked_detail_json, version,
            created_at, updated_at
         ) VALUES (?, ?, ?, 'queued', '[\"recheck\"]', 2, NULL, ?, NULL, ?, NULL, NULL, 1, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(&refreshed.task_id)
    .bind(&refreshed.repo_id)
    .bind(&refreshed.boundary_head)
    .bind(refreshed.policy_revision)
    .bind(&now)
    .bind(&now)
    .execute(refreshed.db.pool())
    .await
    .expect("later queued attempt inserts");
    let (state, _) = preflight_state(&refreshed, &refreshed.dependent_id).await;
    assert_eq!(state, "awaiting_review_checkpoint");
}

#[tokio::test]
async fn first_request_changes_then_full_corrected_range_pass_releases() {
    let fixture = seed_fixture().await;
    publish_review(
        &fixture,
        "base-sha",
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::RequestChanges,
    )
    .await;
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "awaiting_review_checkpoint");

    let now = now_rfc3339();
    let correction_head = "corrected-head-sha".to_owned();
    let parent = WorkUnitRepo::begin_integration(
        &*fixture.db,
        CreateWorkUnitIntegration {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: fixture.boundary_id.clone(),
            execution_id: fixture.boundary_execution_id.clone(),
            source_workspace_id: fixture.boundary_workspace_id.clone(),
            source_branch: fixture.boundary_branch.clone(),
            source_sha: fixture.boundary_head.clone(),
            target_workspace_id: fixture.integration_workspace_id.clone(),
            target_branch: fixture.integration_branch.clone(),
            target_before_sha: fixture.boundary_head.clone(),
            operation_idempotency_key: format!("correction-integration:{}", fixture.task_id),
            started_at: now.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.integration_started",
            "work_unit",
            &fixture.boundary_id,
            &fixture.task_id,
            &ActorRef::Human(fixture.owner_id.clone()),
        ),
    )
    .await
    .expect("correction integration parent begins");
    let child = WorkUnitRepositoryIntegrationRepo::create(
        &*fixture.db,
        db::CreateWorkUnitRepositoryIntegration {
            id: new_uuid_v4(),
            work_unit_integration_id: parent.record.id.clone(),
            task_id: fixture.task_id.clone(),
            work_unit_id: fixture.boundary_id.clone(),
            execution_id: fixture.boundary_execution_id.clone(),
            repository_set_revision: fixture.repository_set_revision,
            repo_id: fixture.repo_id.clone(),
            source_workspace_id: fixture.boundary_workspace_id.clone(),
            source_branch: fixture.boundary_branch.clone(),
            source_sha: fixture.boundary_head.clone(),
            target_workspace_id: fixture.integration_workspace_id.clone(),
            target_branch: fixture.integration_branch.clone(),
            target_before_sha: fixture.boundary_head.clone(),
            started_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("correction repository integration begins");
    let child = WorkUnitRepositoryIntegrationRepo::transition(
        &*fixture.db,
        &child.id,
        child.version,
        db::WorkUnitRepositoryIntegrationOutcome::Success,
        Some(&correction_head),
        None,
        Some(&now),
        &now,
    )
    .await
    .expect("correction integration succeeds");
    WorkUnitRepo::record_integration(
        &*fixture.db,
        db::RecordWorkUnitIntegration {
            id: parent.record.id.clone(),
            expected_version: parent.record.version,
            outcome: db::WorkUnitIntegrationOutcome::Success,
            target_after_sha: Some(correction_head.clone()),
            conflict_metadata_json: None,
            finished_at: now.clone(),
            updated_at: now.clone(),
        },
        event(
            "work_unit.integration_succeeded",
            "work_unit",
            &fixture.boundary_id,
            &fixture.task_id,
            &ActorRef::Human(fixture.owner_id.clone()),
        ),
    )
    .await
    .expect("correction integration succeeds");
    publish_review(
        &fixture,
        "base-sha",
        &correction_head,
        &child.id,
        ReviewVerdict::Pass,
    )
    .await;
    let (state, reason) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "ready", "{reason:?}");
}

#[tokio::test]
async fn stale_policy_pass_is_not_accepted() {
    let fixture = seed_fixture().await;
    publish_review(
        &fixture,
        "base-sha",
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::Pass,
    )
    .await;
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "ready");
    let now = now_rfc3339();
    ReviewPolicyRepo::write_task_review_policy(
        &*fixture.db,
        WriteTaskReviewPolicy {
            task_id: fixture.task_id.clone(),
            expected_revision: Some(fixture.policy_revision),
            policy: policy_document(ReviewRiskClass::R2),
            digest: digest('e'),
            source: ReviewPolicySource::Owner,
            created_by_user_id: fixture.owner_id.clone(),
            gate_revisions: Vec::new(),
            initial_bases: Vec::new(),
            events: Vec::new(),
            created_at: now,
        },
    )
    .await
    .expect("policy revision advances");
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "awaiting_review_checkpoint");
}

#[tokio::test]
async fn incomplete_or_superseded_boundaries_do_not_gate_their_own_members() {
    let fixture = seed_fixture().await;
    let now = now_rfc3339();
    let member_id = new_uuid_v4();
    let owner = ActorRef::Human(fixture.owner_id.clone());
    WorkUnitRepo::create(
        &*fixture.db,
        CreateWorkUnit {
            id: member_id.clone(),
            task_id: fixture.task_id.clone(),
            parent_work_unit_id: None,
            title: "Open combined member".to_owned(),
            scope: "Still producing the combined boundary".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(fixture.agent_id.clone())),
            requires_integration: true,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: vec![fixture.repo_id.clone()],
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: owner.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.created",
            "work_unit",
            &member_id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("open combined member inserts");
    WorkUnitRepo::add_dependency(
        &*fixture.db,
        AddWorkUnitDependency {
            work_unit_id: member_id.clone(),
            depends_on_work_unit_id: fixture.boundary_id.clone(),
            expected_version: 1,
            created_by: owner,
            created_at: now.clone(),
        },
        event(
            "work_unit.dependency_added",
            "work_unit",
            &member_id,
            &fixture.task_id,
            &ActorRef::Human(fixture.owner_id.clone()),
        ),
    )
    .await
    .expect("member dependency inserts");
    sqlx::query(
        "INSERT INTO review_plan_checkpoint (
            task_id, plan_artifact_id, plan_key, work_unit_ids_json,
            repository_ids_json, reason, state, created_at, superseded_at
         ) VALUES (?, ?, 'combined', ?, ?, 'Combined coverage', 'active', ?, NULL)",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.plan_artifact_id)
    .bind(serde_json::to_string(&[&fixture.boundary_id, &member_id]).expect("combined ids"))
    .bind(serde_json::to_string(&[&fixture.repo_id]).expect("combined repositories"))
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("combined checkpoint inserts");
    sqlx::query(
        "UPDATE review_plan_checkpoint SET state = 'superseded', superseded_at = ?
         WHERE task_id = ? AND plan_key = 'after-boundary'",
    )
    .bind(&now)
    .bind(&fixture.task_id)
    .execute(fixture.db.pool())
    .await
    .expect("first checkpoint supersedes");
    let (member_state, _) = preflight_state(&fixture, &member_id).await;
    assert_ne!(member_state, "awaiting_review_checkpoint");
    let (dependent_state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(dependent_state, "ready");
    sqlx::query(
        "UPDATE review_plan_checkpoint SET state = 'superseded', superseded_at = ?
         WHERE task_id = ? AND plan_key = 'combined'",
    )
    .bind(now_rfc3339())
    .bind(&fixture.task_id)
    .execute(fixture.db.pool())
    .await
    .expect("combined checkpoint supersedes");
    let (dependent_state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(dependent_state, "ready");
}

#[tokio::test]
async fn provider_start_rechecks_the_barrier_after_admission() {
    let fixture = seed_fixture().await;
    publish_review(
        &fixture,
        "base-sha",
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::Pass,
    )
    .await;
    try_start(&fixture, &fixture.dependent_id)
        .await
        .expect("passing review admits the Execution");
    let execution_id: String = sqlx::query_scalar(
        "SELECT id FROM execution WHERE work_unit_id = ? AND status = 'running'",
    )
    .bind(&fixture.dependent_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("running execution");
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO review_checkpoint (
            id, task_id, repo_id, state, reasons_json, attempt, base_commit, head_commit,
            range_id, policy_revision, blocked_code, blocked_detail_json, version,
            created_at, updated_at
         ) VALUES (?, ?, ?, 'queued', '[\"recheck\"]', 2, NULL, ?, NULL, ?, NULL, NULL, 1, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(&fixture.boundary_head)
    .bind(fixture.policy_revision)
    .bind(&now)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("later queued attempt inserts");
    let claim = db::CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "execution.provider_start_attempted".to_owned(),
        entity_type: "execution".to_owned(),
        entity_id: execution_id.clone(),
        actor_type: "agent".to_owned(),
        actor_id: Some(fixture.agent_id.clone()),
        scope_type: "task".to_owned(),
        scope_id: fixture.task_id.clone(),
        correlation_id: execution_id.clone(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some(format!("execution.provider_start_attempted:{execution_id}")),
        payload_json: "{}".to_owned(),
        created_at: now,
    };
    let error = ExecutionRepo::claim_provider_start(&*fixture.db, &execution_id, claim)
        .await
        .expect_err("a stale barrier must reject Provider Start");
    assert!(
        error
            .to_string()
            .contains("FORGE_WU_ADMISSION_DEPENDENCY_UNSATISFIED"),
        "{error:?}"
    );
}

async fn assert_list_matches_readiness(fixture: &Fixture) {
    let service = work_unit_service(fixture);
    let source = services::CollaborationActorSource::Human(fixture.owner_id.clone());
    let units = service
        .list_with_readiness(source.clone(), &fixture.task_id)
        .await
        .expect("list with checkpoint waits");
    assert!(units
        .iter()
        .any(|(unit, _)| unit.id == fixture.dependent_id));
    for (unit, listed) in units {
        let exact = service
            .readiness(source.clone(), &unit.id)
            .await
            .expect("single readiness");
        assert_eq!(listed, exact, "readiness for {}", unit.id);
    }
}

#[tokio::test]
async fn consumer_readiness_and_workspace_prepare_wait_for_the_checkpoint() {
    let fixture = seed_fixture().await;
    let source = services::CollaborationActorSource::Human(fixture.owner_id.clone());
    assert_list_matches_readiness(&fixture).await;
    let readiness = work_unit_service(&fixture)
        .readiness(source.clone(), &fixture.dependent_id)
        .await
        .expect("readiness");
    assert!(!readiness.runnable);
    let before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM workspace_group WHERE work_unit_id = ?")
            .bind(&fixture.dependent_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("group count");
    let error = work_unit_service(&fixture)
        .prepare_workspace_group(source, &fixture.dependent_id)
        .await
        .expect_err("pending checkpoint blocks consumer workspace preparation");
    assert!(
        error.to_string().contains("review.checkpoint.pending"),
        "{error}"
    );
    let after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM workspace_group WHERE work_unit_id = ?")
            .bind(&fixture.dependent_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("group count");
    assert_eq!(
        before, after,
        "preparation must not create a consumer group"
    );
    publish_review(
        &fixture,
        "base-sha",
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::Pass,
    )
    .await;
    assert_list_matches_readiness(&fixture).await;
    let readiness = work_unit_service(&fixture)
        .readiness(
            services::CollaborationActorSource::Human(fixture.owner_id.clone()),
            &fixture.dependent_id,
        )
        .await
        .expect("readiness after pass");
    assert!(
        readiness.runnable,
        "the consumer becomes runnable after pass"
    );
}

fn commit_git_file(path: &std::path::Path, file: &str, content: &str, message: &str) -> String {
    std::fs::write(path.join(file), content).expect("commit file");
    let git = |arguments: &[&str]| {
        let output = std::process::Command::new("git")
            .args(arguments)
            .current_dir(path)
            .output()
            .expect("git command runs");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            arguments,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("git output is UTF-8")
    };
    git(&["add", file]);
    git(&["commit", "-m", message]);
    git(&["rev-parse", "HEAD"]).trim().to_owned()
}

fn initialize_git_repository(path: &std::path::Path) -> (String, String) {
    std::fs::create_dir_all(path).expect("repository directory");
    let git = |arguments: &[&str]| {
        let output = std::process::Command::new("git")
            .args(arguments)
            .current_dir(path)
            .output()
            .expect("git command runs");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            arguments,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("git output is UTF-8")
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["config", "user.name", "Fixture"]);
    std::fs::write(path.join("base.txt"), "base\n").expect("base file");
    git(&["add", "base.txt"]);
    git(&["commit", "-m", "base"]);
    let base = git(&["rev-parse", "HEAD"]).trim().to_owned();
    std::fs::write(path.join("head.txt"), "head\n").expect("head file");
    git(&["add", "head.txt"]);
    git(&["commit", "-m", "head"]);
    let head = git(&["rev-parse", "HEAD"]).trim().to_owned();
    (base, head)
}

#[tokio::test]
async fn identity_checkpoint_is_not_exempted_by_a_final_packet_member() {
    let fixture = seed_fixture().await;
    let now = now_rfc3339();
    sqlx::query(
        "UPDATE review_plan_checkpoint SET state = 'superseded', superseded_at = ?
         WHERE task_id = ? AND plan_key = 'after-boundary'",
    )
    .bind(&now)
    .bind(&fixture.task_id)
    .execute(fixture.db.pool())
    .await
    .expect("initial checkpoint supersedes");
    for (key, work_units) in [
        ("identity", vec![fixture.boundary_id.clone()]),
        (
            "final-coverage",
            vec![fixture.boundary_id.clone(), fixture.dependent_id.clone()],
        ),
    ] {
        sqlx::query(
            "INSERT INTO review_plan_checkpoint (
                task_id, plan_artifact_id, plan_key, work_unit_ids_json,
                repository_ids_json, reason, state, created_at, superseded_at
             ) VALUES (?, ?, ?, ?, ?, 'Exact packet boundary', 'active', ?, NULL)",
        )
        .bind(&fixture.task_id)
        .bind(&fixture.plan_artifact_id)
        .bind(key)
        .bind(serde_json::to_string(&work_units).expect("checkpoint work units"))
        .bind(serde_json::to_string(&[&fixture.repo_id]).expect("checkpoint repositories"))
        .bind(&now)
        .execute(fixture.db.pool())
        .await
        .expect("plan checkpoint inserts");
    }
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(
        state, "awaiting_review_checkpoint",
        "final-coverage membership must not exempt the identity boundary"
    );
    publish_review(
        &fixture,
        "base-sha",
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::Pass,
    )
    .await;
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "ready");
}

#[tokio::test]
async fn multi_repo_boundary_uses_each_units_selected_repository() {
    let fixture = seed_fixture().await;
    let now = now_rfc3339();
    let task = TaskRepo::get_by_id(&*fixture.db, &fixture.task_id, false)
        .await
        .expect("task lookup")
        .expect("task exists");
    let second_repo_id = new_uuid_v4();
    RepoRepo::create(
        &*fixture.db,
        CreateRepo {
            id: second_repo_id.clone(),
            project_id: task.project_id.clone(),
            name: "barrier-second".to_owned(),
            remote_url: "https://example.invalid/barrier-second.git".to_owned(),
            local_path: None,
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("second repository inserts");
    let current = TaskRepositorySetRepo::get_current(&*fixture.db, &fixture.task_id)
        .await
        .expect("current repository set")
        .expect("repository set exists");
    TaskRepositorySetRepo::create_revision(
        &*fixture.db,
        db::CreateTaskRepositorySetRevision {
            task_id: fixture.task_id.clone(),
            expected_current_revision: current.revision,
            expected_current_digest: current.digest.clone(),
            repositories: vec![
                TaskRepositoryWrite {
                    repo_id: fixture.repo_id.clone(),
                    role: TaskRepositoryRole::Primary,
                },
                TaskRepositoryWrite {
                    repo_id: second_repo_id.clone(),
                    role: TaskRepositoryRole::Affected,
                },
            ],
            source_kind: "coordinator_replan".to_owned(),
            source_ref: None,
            decision_id: None,
            human_decision_request_id: None,
            force_new_revision: true,
            created_at: now.clone(),
        },
    )
    .await
    .expect("second repository revision inserts");
    let second_unit_id = new_uuid_v4();
    let owner = ActorRef::Human(fixture.owner_id.clone());
    WorkUnitRepo::create(
        &*fixture.db,
        CreateWorkUnit {
            id: second_unit_id.clone(),
            task_id: fixture.task_id.clone(),
            parent_work_unit_id: None,
            title: "Second repository boundary".to_owned(),
            scope: "Write the affected repository".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(fixture.agent_id.clone())),
            requires_integration: true,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: vec![second_repo_id.clone()],
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: owner.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.created",
            "work_unit",
            &second_unit_id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("second repository WorkUnit inserts");
    sqlx::query(
        "UPDATE review_plan_checkpoint SET state = 'superseded', superseded_at = ?
         WHERE task_id = ? AND plan_key = 'after-boundary'",
    )
    .bind(&now)
    .bind(&fixture.task_id)
    .execute(fixture.db.pool())
    .await
    .expect("initial checkpoint supersedes");
    sqlx::query(
        "INSERT INTO review_plan_checkpoint (
            task_id, plan_artifact_id, plan_key, work_unit_ids_json,
            repository_ids_json, reason, state, created_at, superseded_at
         ) VALUES (?, ?, 'multi', ?, ?, 'Two repository boundary', 'active', ?, NULL)",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.plan_artifact_id)
    .bind(
        serde_json::to_string(&[&fixture.boundary_id, &second_unit_id])
            .expect("multi checkpoint work units"),
    )
    .bind(
        serde_json::to_string(&[&fixture.repo_id, &second_repo_id])
            .expect("multi checkpoint repositories"),
    )
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("multi checkpoint inserts");
    let rows = sqlx::query(
        "SELECT repo_id, work_unit_count, integrated_work_unit_count, head_commit
         FROM review_plan_checkpoint_repo_boundary
         WHERE task_id = ? AND plan_key = 'multi'
         ORDER BY repo_id",
    )
    .bind(&fixture.task_id)
    .fetch_all(fixture.db.pool())
    .await
    .expect("multi boundary rows");
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(
            row.try_get::<i64, _>("work_unit_count")
                .expect("work unit count"),
            1,
            "each repository counts only the boundary unit that writes it"
        );
        let repo_id: String = row.try_get("repo_id").expect("repo id");
        if repo_id == fixture.repo_id {
            assert_eq!(
                row.try_get::<i64, _>("integrated_work_unit_count")
                    .expect("integrated count"),
                1
            );
            assert_eq!(
                row.try_get::<String, _>("head_commit").expect("head"),
                fixture.boundary_head
            );
        } else {
            assert_eq!(repo_id, second_repo_id);
            assert_eq!(
                row.try_get::<i64, _>("integrated_work_unit_count")
                    .expect("integrated count"),
                0
            );
            assert!(row
                .try_get::<Option<String>, _>("head_commit")
                .expect("head")
                .is_none());
        }
    }
}

#[tokio::test]
async fn r1_explicit_boundary_is_scheduled_before_dependent_work() {
    let repository = tempfile::tempdir().expect("repository tempdir");
    let (base, head) = initialize_git_repository(repository.path());
    let fixture = fixture_with(
        ReviewRiskClass::R1,
        Some(repository.path().to_path_buf()),
        &base,
        &head,
    )
    .await;
    run_task_dispatch(&fixture).await;
    ReviewScheduler::new(
        Arc::clone(&fixture.db),
        std::env::temp_dir().join("forge-review-barrier"),
    )
    .reconcile_task(&fixture.task_id)
    .await
    .expect("R1 reconciliation");
    let checkpoints: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM review_checkpoint
         WHERE task_id = ? AND repo_id = ? AND head_commit = ?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(&fixture.boundary_head)
    .fetch_one(fixture.db.pool())
    .await
    .expect("checkpoint count");
    assert_eq!(
        checkpoints, 1,
        "an explicit R1 plan boundary must be scheduled"
    );
}

#[tokio::test]
async fn unchanged_boundary_at_review_baseline_releases_without_a_report() {
    let fixture = fixture_with_boundary_outcome(
        ReviewRiskClass::R2,
        None,
        "base-sha",
        "base-sha",
        db::WorkUnitRepositoryIntegrationOutcome::Unchanged,
    )
    .await;
    let outcome: String =
        sqlx::query_scalar("SELECT outcome FROM work_unit_repository_integration WHERE id = ?")
            .bind(&fixture.boundary_integration_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("boundary integration outcome");
    assert_eq!(outcome, "unchanged");
    assert_eq!(fixture.boundary_head, "base-sha");

    let (state, reason) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "ready", "{reason:?}");
    let reports: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM review_range_report WHERE task_id = ?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("review report count");
    assert_eq!(reports, 0, "an unchanged baseline invents no ReviewReport");
    try_start(&fixture, &fixture.dependent_id)
        .await
        .expect("the unchanged baseline releases the dependent Execution");
}

#[tokio::test]
async fn later_independent_integration_schedules_the_latest_head_before_dependent_runs() {
    let repository = tempfile::tempdir().expect("repository tempdir");
    let (base, boundary_head) = initialize_git_repository(repository.path());
    let fixture = fixture_with(
        ReviewRiskClass::R1,
        Some(repository.path().to_path_buf()),
        &base,
        &boundary_head,
    )
    .await;
    run_task_dispatch(&fixture).await;
    publish_review(
        &fixture,
        &base,
        &boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::Pass,
    )
    .await;
    let (state, reason) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "ready", "{reason:?}");

    let later_head = commit_git_file(
        repository.path(),
        "later.txt",
        "later\n",
        "independent later commit",
    );
    let (later_unit_id, later_execution_id, later_workspace_id, later_branch) =
        completed_repository_work_unit(&fixture, "Later independent", &boundary_head, &later_head)
            .await;
    let later_integration_id = integrate_work_unit_success(
        &fixture,
        &later_unit_id,
        &later_execution_id,
        &later_workspace_id,
        &later_branch,
        &later_head,
        &boundary_head,
        &later_head,
        &format!("later-independent:{}", fixture.task_id),
    )
    .await;
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "awaiting_review_checkpoint");
    assert!(
        WorkUnitRepo::list_active_execution_ids(&*fixture.db, &fixture.dependent_id)
            .await
            .expect("dependent active executions")
            .is_empty(),
        "the dependent candidate must be inactive"
    );
    assert!(
        WorkUnitRepo::list_dependencies(&*fixture.db, &fixture.dependent_id)
            .await
            .expect("dependent dependencies")
            .iter()
            .all(|dependency| dependency.satisfied),
        "the dependent candidate must be dependency-ready"
    );

    let created = ReviewScheduler::new(
        Arc::clone(&fixture.db),
        std::env::temp_dir().join("forge-review-barrier"),
    )
    .reconcile_task(&fixture.task_id)
    .await
    .expect("latest-head reconciliation");
    assert!(created >= 1, "the later independent head is scheduled");
    let queued: (String, String, Option<String>) = sqlx::query_as(
        "SELECT head_commit, state, base_commit FROM review_checkpoint
         WHERE task_id = ? AND repo_id = ? AND head_commit = ?
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(&later_head)
    .fetch_one(fixture.db.pool())
    .await
    .expect("latest-head checkpoint");
    assert_eq!(queued.0, later_head);
    assert_eq!(queued.1, "pending");
    assert_eq!(queued.2.as_deref(), Some(boundary_head.as_str()));
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "awaiting_review_checkpoint");

    publish_review(
        &fixture,
        &boundary_head,
        &later_head,
        &later_integration_id,
        ReviewVerdict::Pass,
    )
    .await;
    let (state, reason) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "ready", "{reason:?}");
    try_start(&fixture, &fixture.dependent_id)
        .await
        .expect("the latest-head pass releases the dependent Execution");
}

#[tokio::test]
async fn stale_unstarted_boundary_is_reserved_once_at_the_current_head() {
    let repository = tempfile::tempdir().expect("repository tempdir");
    let (base, boundary) = initialize_git_repository(repository.path());
    let fixture = fixture_with(
        ReviewRiskClass::R2,
        Some(repository.path().to_path_buf()),
        &base,
        &boundary,
    )
    .await;
    let consumer = WorkUnitRepo::get_by_id(&*fixture.db, &fixture.dependent_id)
        .await
        .expect("consumer lookup")
        .expect("consumer present");
    let owner = ActorRef::Human(fixture.owner_id.clone());
    WorkUnitRepo::add_dependency(
        &*fixture.db,
        AddWorkUnitDependency {
            work_unit_id: consumer.id.clone(),
            depends_on_work_unit_id: fixture.independent_id.clone(),
            expected_version: consumer.version,
            created_by: owner.clone(),
            created_at: now_rfc3339(),
        },
        event(
            "work_unit.dependency_added",
            "work_unit",
            &consumer.id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("consumer still waits on another prerequisite");
    run_task_dispatch(&fixture).await;
    let scheduler = ReviewScheduler::new(
        Arc::clone(&fixture.db),
        std::env::temp_dir().join("forge-review-barrier"),
    );
    scheduler
        .reconcile_task(&fixture.task_id)
        .await
        .expect("first reservation");
    let head = commit_git_file(
        repository.path(),
        "later.txt",
        "later\n",
        "independent delta",
    );
    let (unit, execution, workspace, branch) =
        completed_repository_work_unit(&fixture, "Independent delta", &boundary, &head).await;
    integrate_work_unit_success(
        &fixture,
        &unit,
        &execution,
        &workspace,
        &branch,
        &head,
        &boundary,
        &head,
        &format!("independent:{}", fixture.task_id),
    )
    .await;
    for _ in 0..4 {
        scheduler
            .reconcile_task(&fixture.task_id)
            .await
            .expect("repeat reconciliation");
    }
    let history: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM review_checkpoint WHERE task_id=?")
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("history");
    assert_eq!(
        history, 2,
        "one cancelled reservation and one current review"
    );
    let chargeable: Vec<(String, String)> = sqlx::query_as(
        "SELECT head_commit,state FROM chargeable_review_checkpoint WHERE task_id=?",
    )
    .bind(&fixture.task_id)
    .fetch_all(fixture.db.pool())
    .await
    .expect("chargeable reviews");
    assert_eq!(chargeable, vec![(head, "pending".to_owned())]);
}

#[tokio::test]
async fn stale_policy_pass_refreshes_once_without_releasing_consumers() {
    check_policy_refresh(false).await;
}

#[tokio::test]
async fn resume_policy_refresh_after_interrupted_activation() {
    check_policy_refresh(true).await;
}

async fn check_policy_refresh(interrupted: bool) {
    let repository = tempfile::tempdir().expect("repository tempdir");
    let (base, boundary_head) = initialize_git_repository(repository.path());
    let fixture = fixture_with(
        ReviewRiskClass::R1,
        Some(repository.path().to_path_buf()),
        &base,
        &boundary_head,
    )
    .await;
    run_task_dispatch(&fixture).await;
    publish_review(
        &fixture,
        &base,
        &boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::Pass,
    )
    .await;
    let (state, reason) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "ready", "{reason:?}");

    let now = now_rfc3339();
    ReviewPolicyRepo::write_task_review_policy(
        &*fixture.db,
        WriteTaskReviewPolicy {
            task_id: fixture.task_id.clone(),
            expected_revision: Some(fixture.policy_revision),
            policy: policy_document(ReviewRiskClass::R1),
            digest: digest('e'),
            source: ReviewPolicySource::Owner,
            created_by_user_id: fixture.owner_id.clone(),
            gate_revisions: Vec::new(),
            initial_bases: Vec::new(),
            events: Vec::new(),
            created_at: now,
        },
    )
    .await
    .expect("policy revision advances");
    let (state, _) = preflight_state(&fixture, &fixture.dependent_id).await;
    assert_eq!(state, "awaiting_review_checkpoint");
    if interrupted {
        let reserved = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
            &*fixture.db,
            UpsertQueuedReviewCheckpoint {
                checkpoint: ReviewCheckpoint {
                    id: new_uuid_v4(),
                    task_id: fixture.task_id.clone(),
                    repo_id: fixture.repo_id.clone(),
                    state: ReviewCheckpointState::Queued,
                    reasons: vec![ReviewCheckpointReason::AfterWorkUnit],
                    attempt: 2,
                    base_commit: None,
                    head_commit: boundary_head.clone(),
                    range_id: None,
                    policy_revision: fixture.policy_revision + 1,
                    blocked_code: None,
                    blocked_detail_json: None,
                    version: 1,
                    created_at: now_rfc3339(),
                    updated_at: now_rfc3339(),
                },
                request: None,
                supersede: Vec::new(),
                events: Vec::new(),
            },
        )
        .await
        .expect("queued review checkpoint inserts");
        assert_eq!(reserved.state, ReviewCheckpointState::Queued);
    }
    let scheduler = ReviewScheduler::new(
        Arc::clone(&fixture.db),
        std::env::temp_dir().join("forge-review-barrier"),
    );
    for _ in 0..4 {
        scheduler
            .reconcile_task(&fixture.task_id)
            .await
            .expect("policy refresh");
    }
    let attempts: Vec<(String, Option<String>, String)> = sqlx::query_as(
        "SELECT head_commit,base_commit,state FROM review_checkpoint
         WHERE task_id=? AND repo_id=? AND policy_revision=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(fixture.policy_revision + 1)
    .fetch_all(fixture.db.pool())
    .await
    .expect("refreshed review");
    assert_eq!(
        attempts,
        vec![(boundary_head, Some(base), "pending".to_owned())]
    );
    assert_eq!(
        preflight_state(&fixture, &fixture.dependent_id).await.0,
        "awaiting_review_checkpoint"
    );
}
