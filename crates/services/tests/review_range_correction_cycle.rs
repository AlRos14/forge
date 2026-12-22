//! Full local range-review correction cycle.
//!
//! Touched invariants: INV-016, INV-017, INV-018, INV-029, INV-030, INV-033,
//! INV-034, and INV-038. The fixture uses one real temporary Git repository:
//! a failed range review, schema-3 triage, an assigned correction, normal
//! workspace preparation and Execution, automatic local integration, the
//! corrected range checkpoint, a passing report, and release of the dependent
//! WorkUnit. It never touches a real Project or provider.

use std::{path::Path, sync::Arc};

use db::{
    create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations, ActivateReviewCheckpoint,
    ActorKind, ActorRef, AddWorkUnitDependency, AgentRepo, AgentStatus, ArtifactKind,
    ArtifactStorageKind, CoordinationMode, CreateAgent, CreateArtifact, CreateDomainEvent,
    CreateExecution, CreateProject, CreateRepo, CreateRoleMembership, CreateTask, CreateTaskRole,
    CreateWorkUnit, CreateWorkUnitExecution, CreateWorkUnitIntegration, CreateWorkUnitWorkspace,
    CreateWorkspace, CreateWorkspaceGroup, CreateWorkspaceLease, DaemonRepo, DaemonStatus,
    DomainEventRepo, ExecutionRepo, ExecutionStatus, IngestRangeReport, ProjectRepo, RepoRepo,
    ReviewAttributionKind, ReviewBaseSource, ReviewCheckpoint, ReviewCheckpointReason,
    ReviewCheckpointRepo, ReviewCheckpointState, ReviewFinding, ReviewFindingLocation,
    ReviewFindingResolution, ReviewFindingSeverity, ReviewLedgerRepo, ReviewLocationAttribution,
    ReviewPolicyDocument, ReviewPolicyRepo, ReviewPolicySource, ReviewRange,
    ReviewRangeContributor, ReviewRangeReport, ReviewRangeReportRepo, ReviewResolutionOutcome,
    ReviewRiskClass, ReviewSizeThreshold, ReviewTriggerMode, ReviewVerdict, RoleMembershipRepo,
    RoleMembershipStatus, SqliteDb, TaskLifecycleState, TaskRepo, TaskRepositoryRole,
    TaskRepositorySetRepo, TaskRepositoryWrite, TaskReviewBase, TaskRoleRepo, TransitionWorkUnit,
    UpdateDaemonReport, UpsertDaemon, UpsertQueuedReviewCheckpoint, User, UserRepo, WorkMode,
    WorkUnitExecutionRepo, WorkUnitRepo, WorkUnitRepositoryIntegrationRepo, WorkUnitStatus,
    WorkUnitWorkspaceRepo, WorkspaceRepo, WorkspaceStatus, WriteTaskReviewPolicy,
};
use events::EventBus;
use services::{
    review_range::{ReviewCoverageService, ReviewCoverageStatus, ReviewScheduler},
    task_lifecycle::TaskLifecycleService,
    TaskCoordinationService, TaskDispatcher, TaskService, WorkUnitService,
    WorkspaceExecutionLockManager,
};
use sqlx::Row;
use workspace::RepoCacheLockManager;

struct CycleFixture {
    db: Arc<SqliteDb>,
    task_id: String,
    repo_id: String,
    owner_id: String,
    implementer_id: String,
    reviewer_id: String,
    boundary_id: String,
    dependent_id: String,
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
    base_commit: String,
    repo_dir: tempfile::TempDir,
    workspace_root: tempfile::TempDir,
}

fn digest(character: char) -> String {
    character.to_string().repeat(64)
}

fn git(path: &Path, arguments: &[&str]) -> String {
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
}

fn commit_file(path: &Path, file: &str, content: &str, message: &str) -> String {
    std::fs::write(path.join(file), content).expect("commit file");
    git(path, &["add", file]);
    git(path, &["commit", "-m", message]);
    git(path, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn initialize_git_repository(path: &Path) -> (String, String) {
    std::fs::create_dir_all(path).expect("repository directory");
    git(path, &["init", "-b", "main"]);
    git(path, &["config", "user.email", "fixture@example.invalid"]);
    git(path, &["config", "user.name", "Fixture"]);
    let base = commit_file(path, "base.txt", "base\n", "base");
    let boundary = commit_file(path, "boundary.txt", "boundary\n", "boundary");
    (base, boundary)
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

fn policy_document() -> ReviewPolicyDocument {
    ReviewPolicyDocument {
        schema_version: 1,
        risk_class: ReviewRiskClass::R2,
        coverage_required: true,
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

async fn authorized_agent_execution_snapshot(db: &SqliteDb, agent_id: &str) -> String {
    let agent = AgentRepo::get_by_id(db, agent_id)
        .await
        .expect("Agent loads")
        .expect("Agent exists");
    let daemon_id = agent
        .daemon_id
        .as_deref()
        .expect("Agent has its authorized daemon");
    let daemon = DaemonRepo::get_by_id(db, daemon_id)
        .await
        .expect("daemon loads")
        .expect("daemon exists");
    serde_json::json!({
        "agent_id": &agent.id,
        "profile_id": &agent.profile_id,
        "executor_type": &agent.executor_type,
        "resolved_daemon_id": &daemon.id,
        "daemon_authority": db::daemon_authority_snapshot(&agent, &daemon),
        "config": {}
    })
    .to_string()
}

async fn fixture() -> CycleFixture {
    fixture_with_reviewer_executor("shell").await
}

async fn fixture_with_reviewer_executor(reviewer_executor: &str) -> CycleFixture {
    let repo_dir = tempfile::tempdir().expect("repository tempdir");
    let workspace_root = tempfile::tempdir().expect("workspace tempdir");
    let (base_commit, boundary_head) = initialize_git_repository(repo_dir.path());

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
            display_name: Some("Cycle owner".to_owned()),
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
            hostname: "cycle-host".to_owned(),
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
            detected_clis_json: r#"[{"kind":"shell","availability":"authenticated"},{"kind":"codex","availability":"authenticated"}]"#.to_owned(),
            labels_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("daemon reports shell");
    let project_id = new_uuid_v4();
    ProjectRepo::create_with_owner_membership(
        &*db,
        CreateProject {
            id: project_id.clone(),
            name: "Range cycle".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: Some(owner_id.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &new_uuid_v4(),
    )
    .await
    .expect("project inserts");
    let repo_id = new_uuid_v4();
    RepoRepo::create(
        &*db,
        CreateRepo {
            id: repo_id.clone(),
            project_id: project_id.clone(),
            name: "cycle-repo".to_owned(),
            remote_url: "https://example.invalid/cycle.git".to_owned(),
            local_path: Some(repo_dir.path().to_string_lossy().into_owned()),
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
            title: "Range correction cycle".to_owned(),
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
    let implementer_id = new_uuid_v4();
    AgentRepo::create(
        &*db,
        CreateAgent {
            id: implementer_id.clone(),
            name: "Cycle implementer".to_owned(),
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
    .expect("implementer inserts");
    let reviewer_id = new_uuid_v4();
    AgentRepo::create(
        &*db,
        CreateAgent {
            id: reviewer_id.clone(),
            name: "Cycle reviewer".to_owned(),
            description: None,
            executor_type: reviewer_executor.to_owned(),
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
    .expect("reviewer inserts");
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
            actor_id: implementer_id.clone(),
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
    RoleMembershipRepo::add(
        &*db,
        CreateRoleMembership {
            id: new_uuid_v4(),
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
            scope: "Create the boundary commit".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(implementer_id.clone())),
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
    .expect("boundary inserts");
    let dependent_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*db,
        CreateWorkUnit {
            id: dependent_id.clone(),
            task_id: task_id.clone(),
            parent_work_unit_id: None,
            title: "Dependent".to_owned(),
            scope: "Consume the corrected boundary".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(implementer_id.clone())),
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
    .expect("dependent inserts");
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
            .expect("repository pin")
            .expect("repository pin exists")
            .revision;
    let boundary_group = WorkspaceRepo::create_group_for_work_unit(
        &*db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            work_unit_id: boundary_id.clone(),
            root_path: workspace_root
                .path()
                .join(format!("boundary-{boundary_id}"))
                .to_string_lossy()
                .into_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("boundary group creates");
    let boundary_branch = format!("agent/{task_id}-{boundary_id}");
    let boundary_workspace_id = WorkUnitWorkspaceRepo::create_for_work_unit(
        &*db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: new_uuid_v4(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: workspace_root
                    .path()
                    .join(format!("boundary-{boundary_id}/{repo_id}"))
                    .to_string_lossy()
                    .into_owned(),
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
    .expect("boundary workspace creates")
    .id;
    let boundary_execution_id = new_uuid_v4();
    WorkUnitExecutionRepo::create_for_work_unit(
        &*db,
        CreateWorkUnitExecution {
            execution: CreateExecution {
                id: boundary_execution_id.clone(),
                task_id: task_id.clone(),
                agent_id: Some(implementer_id.clone()),
                actor_ref: Some(ActorRef::Agent(implementer_id.clone())),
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
                    authorized_agent_execution_snapshot(&db, &implementer_id).await,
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
                assigned_principal_id: implementer_id.clone(),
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
            &ActorRef::Agent(implementer_id.clone()),
        ),
    )
    .await
    .expect("boundary execution admits");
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
    .expect("boundary result records");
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
    .expect("boundary execution completes");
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
    .expect("boundary completes");
    let integration_path = workspace_root.path().join(format!("integration-{task_id}"));
    let integration_branch = "integration/main".to_owned();
    let repo_path = repo_dir.path();
    let output = std::process::Command::new("git")
        .args([
            "worktree",
            "add",
            "-b",
            &integration_branch,
            integration_path.to_string_lossy().as_ref(),
            &boundary_head,
        ])
        .current_dir(repo_path)
        .output()
        .expect("integration worktree command");
    assert!(
        output.status.success(),
        "integration worktree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let integration_workspace = WorkspaceRepo::create(
        &*db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            repo_id: repo_id.clone(),
            worktree_path: integration_path.to_string_lossy().into_owned(),
            branch: integration_branch.clone(),
            status: WorkspaceStatus::Ready,
            before_sha: Some(boundary_head.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("integration workspace creates");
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
            target_branch: integration_branch.clone(),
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
    .expect("boundary integration begins");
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
            target_branch: integration_branch.clone(),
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
        db::WorkUnitRepositoryIntegrationOutcome::Success,
        Some(&boundary_head),
        None,
        Some(&now),
        &now,
    )
    .await
    .expect("boundary repository integration succeeds");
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
                .expect("current policy reads")
                .map(|policy| policy.revision),
            policy: policy_document(),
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
    .expect("review policy writes")
    .revision;
    let plan_artifact_id = new_uuid_v4();
    let mut plan_tx = db.pool().begin().await.expect("plan transaction");
    sqlx::query(
        "INSERT INTO artifact_execution_producer (artifact_id, execution_id, task_id)
         VALUES (?, ?, ?)",
    )
    .bind(&plan_artifact_id)
    .bind(&boundary_execution_id)
    .bind(&task_id)
    .execute(&mut *plan_tx)
    .await
    .expect("plan producer inserts");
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
    plan_tx.commit().await.expect("plan transaction commits");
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
    db::TaskLifecycleRepo::transition_task_dispatch(
        &*db,
        db::TransitionTaskDispatch {
            task_id: task_id.clone(),
            operation: db::TaskDispatchOperation::Launch,
            state: db::TaskDispatchState::Running,
            expected_intent_version: 1,
            requested_by_kind: "human".to_owned(),
            requested_by_id: Some(owner_id.clone()),
            reason: None,
            idempotency_key: format!("cycle-launch:{task_id}"),
            request_digest: digest('d'),
            receipt_id: new_uuid_v4(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .expect("Task dispatch runs");
    CycleFixture {
        db,
        task_id,
        repo_id,
        owner_id,
        implementer_id,
        reviewer_id,
        boundary_id,
        dependent_id,
        boundary_workspace_id,
        boundary_branch,
        boundary_execution_id,
        boundary_head,
        boundary_integration_id: child_integration.id,
        integration_workspace_id: integration_workspace.id,
        integration_branch,
        plan_artifact_id,
        policy_revision,
        repository_set_revision,
        base_commit,
        repo_dir,
        workspace_root,
    }
}

async fn coverage_revision(fixture: &CycleFixture) -> i64 {
    ReviewLedgerRepo::load_review_coverage_rows(&*fixture.db, &fixture.task_id, &fixture.repo_id)
        .await
        .expect("coverage rows")
        .state_revision
}

async fn activate_or_reuse_checkpoint(
    fixture: &CycleFixture,
    base_commit: &str,
    head_commit: &str,
    integration_id: &str,
) -> (ReviewCheckpoint, String, String, String) {
    let now = now_rfc3339();
    let policy = ReviewPolicyRepo::get_current_task_review_policy(&*fixture.db, &fixture.task_id)
        .await
        .expect("current policy")
        .expect("policy exists");
    let existing: Option<String> = sqlx::query_scalar(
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
    .expect("existing checkpoint lookup");
    if let Some(checkpoint_id) = existing {
        let checkpoint = ReviewCheckpointRepo::get_review_checkpoint(&*fixture.db, &checkpoint_id)
            .await
            .expect("checkpoint loads")
            .expect("checkpoint exists");
        let range_id = checkpoint.range_id.clone().expect("range exists");
        let review_unit_id: String = sqlx::query_scalar(
            "SELECT review_work_unit_id FROM work_unit_review_range WHERE checkpoint_id = ?",
        )
        .bind(&checkpoint.id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("review unit");
        let range = ReviewCheckpointRepo::get_review_range(&*fixture.db, &range_id)
            .await
            .expect("range loads")
            .expect("range exists");
        return (checkpoint, range_id, review_unit_id, range.range_digest);
    }
    let queued: Option<ReviewCheckpoint> = sqlx::query(
        "SELECT * FROM review_checkpoint
         WHERE task_id = ? AND repo_id = ? AND head_commit = ? AND state = 'queued'
         ORDER BY attempt DESC, created_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(head_commit)
    .fetch_optional(fixture.db.pool())
    .await
    .expect("queued checkpoint lookup")
    .map(|row| ReviewCheckpoint {
        id: row.get("id"),
        task_id: row.get("task_id"),
        repo_id: row.get("repo_id"),
        state: ReviewCheckpointState::Queued,
        reasons: serde_json::from_str(row.get("reasons_json")).expect("reasons"),
        attempt: row.get("attempt"),
        base_commit: row.get("base_commit"),
        head_commit: row.get("head_commit"),
        range_id: row.get("range_id"),
        policy_revision: row.get("policy_revision"),
        blocked_code: row.get("blocked_code"),
        blocked_detail_json: row.get("blocked_detail_json"),
        version: row.get("version"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    });
    let (checkpoint_id, expected_version, attempt) = if let Some(queued) = queued {
        (queued.id, queued.version, queued.attempt)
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
        .expect("queued checkpoint inserts");
        (checkpoint.id, checkpoint.version, checkpoint.attempt)
    };
    let range_id = new_uuid_v4();
    let review_unit_id = new_uuid_v4();
    let range_digest = digest('1');
    let activation = ActivateReviewCheckpoint {
        checkpoint_id: checkpoint_id.clone(),
        expected_version,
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
            actor: ActorRef::Agent(fixture.implementer_id.clone()),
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
            checkpoint_id: checkpoint_id.clone(),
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
        .expect("checkpoint activates");
    let _ = attempt;
    (checkpoint, range_id, review_unit_id, range_digest)
}

#[allow(clippy::too_many_arguments)]
async fn publish_range_review(
    fixture: &CycleFixture,
    base_commit: &str,
    head_commit: &str,
    integration_id: &str,
    verdict: ReviewVerdict,
    finding: Option<(&str, ReviewFindingSeverity)>,
    resolutions: &[(String, ReviewResolutionOutcome)],
) -> (String, String, String) {
    let now = now_rfc3339();
    let (checkpoint, range_id, review_unit_id, range_digest) =
        activate_or_reuse_checkpoint(fixture, base_commit, head_commit, integration_id).await;
    let frozen = ReviewCheckpointRepo::get_work_unit_review_range(&*fixture.db, &review_unit_id)
        .await
        .expect("frozen review range loads")
        .expect("frozen review range exists");
    let frozen_finding_ids = frozen
        .input_findings
        .iter()
        .map(|finding| finding.finding_id.as_str())
        .collect::<Vec<_>>();
    let group = WorkspaceRepo::create_group_for_work_unit(
        &*fixture.db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: review_unit_id.clone(),
            root_path: fixture
                .workspace_root
                .path()
                .join(format!("review-{review_unit_id}"))
                .to_string_lossy()
                .into_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("reviewer group creates");
    let existing_workspace =
        WorkUnitWorkspaceRepo::list_by_work_unit_id(&*fixture.db, &review_unit_id)
            .await
            .expect("reviewer workspaces");
    if existing_workspace.is_empty() {
        WorkUnitWorkspaceRepo::create_for_work_unit(
            &*fixture.db,
            CreateWorkUnitWorkspace {
                workspace: CreateWorkspace {
                    id: new_uuid_v4(),
                    task_id: fixture.task_id.clone(),
                    repo_id: fixture.repo_id.clone(),
                    worktree_path: fixture
                        .workspace_root
                        .path()
                        .join(format!(
                            "review-{review_unit_id}/{}/{}",
                            fixture.repo_id, head_commit
                        ))
                        .to_string_lossy()
                        .into_owned(),
                    branch: format!("review/{review_unit_id}"),
                    status: WorkspaceStatus::Ready,
                    before_sha: Some(head_commit.to_owned()),
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
                work_unit_id: review_unit_id.clone(),
                workspace_group_id: group.id.clone(),
            },
        )
        .await
        .expect("reviewer workspace creates");
    }
    let review_execution_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM execution WHERE task_id = ? AND work_unit_id = ? AND status IN ('running','completed')
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(&review_unit_id)
    .fetch_optional(fixture.db.pool())
    .await
    .expect("review execution lookup");
    let review_execution_id = if let Some(id) = review_execution_id {
        id
    } else {
        let id = new_uuid_v4();
        WorkUnitExecutionRepo::create_for_work_unit(
            &*fixture.db,
            CreateWorkUnitExecution {
                execution: CreateExecution {
                    id: id.clone(),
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
                        authorized_agent_execution_snapshot(&fixture.db, &fixture.reviewer_id)
                            .await,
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
                &id,
                &fixture.task_id,
                &ActorRef::Agent(fixture.reviewer_id.clone()),
            ),
        )
        .await
        .expect("reviewer execution admits");
        id
    };
    let checkpoint = ReviewCheckpointRepo::get_review_checkpoint(&*fixture.db, &checkpoint.id)
        .await
        .expect("checkpoint reloads")
        .expect("checkpoint exists");
    let report_artifact_id = new_uuid_v4();
    let report_digest = digest('3');
    let verdict_json = verdict.to_string();
    let content = serde_json::json!({
        "schema_version": 2,
        "kind": "review_report",
        "verdict": verdict_json,
        "summary": "cycle fixture report",
        "criteria": [],
        "questions": [],
        "evidence_considered": [],
        "findings": [],
        "resolutions": resolutions
            .iter()
            .map(|(finding_id, outcome)| serde_json::json!({
                "finding_id": finding_id,
                "outcome": outcome.to_string(),
                "evidence": "The corrected integrated range proves this finding closed."
            }))
            .collect::<Vec<_>>(),
        "subject": {
            "task_id": fixture.task_id,
            "review_execution_id": review_execution_id,
            "workspace_id": null,
            "base_commit_sha": null,
            "head_commit_sha": null,
            "workspace_snapshot_digest": null,
            "kind": "commit_range",
            "checkpoint_id": checkpoint.id,
            "range": {"id": range_id, "range_digest": range_digest},
            "input_findings_digest": frozen.input_findings_digest
        }
    })
    .to_string();
    for (finding_id, _) in resolutions {
        assert!(
            frozen_finding_ids.contains(&finding_id.as_str()),
            "resolution must name a finding frozen into the scheduler-created review input"
        );
    }
    let mut findings = Vec::new();
    if let Some((label, severity)) = finding {
        let finding_id = new_uuid_v4();
        let finding_row = ReviewFinding {
            id: finding_id.clone(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            range_id: range_id.clone(),
            report_artifact_id: report_artifact_id.clone(),
            ordinal: 0,
            label: label.to_owned(),
            severity,
            title: "Correct the boundary".to_owned(),
            evidence: "The boundary needs one bounded correction.".to_owned(),
            invariant: None,
            anchor_commit: head_commit.to_owned(),
            digest: digest('4'),
            created_at: now.clone(),
        };
        let location = ReviewFindingLocation {
            finding_id: finding_id.clone(),
            task_id: fixture.task_id.clone(),
            ordinal: 0,
            path: "boundary.txt".to_owned(),
            line_start: Some(1),
            line_end: Some(1),
            attribution: ReviewLocationAttribution {
                kind: ReviewAttributionKind::WorkUnit,
                work_unit_id: Some(fixture.boundary_id.clone()),
                execution_id: Some(fixture.boundary_execution_id.clone()),
                actor: Some(ActorRef::Agent(fixture.implementer_id.clone())),
                commit_sha: Some(head_commit.to_owned()),
                integration_id: Some(integration_id.to_owned()),
                line_count: 1,
            },
        };
        findings.push((finding_row, vec![location]));
    }
    let resolution_rows = resolutions
        .iter()
        .map(|(finding_id, outcome)| ReviewFindingResolution {
            id: new_uuid_v4(),
            finding_id: finding_id.clone(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            outcome: *outcome,
            anchor_commit: head_commit.to_owned(),
            report_artifact_id: Some(report_artifact_id.clone()),
            decision_id: None,
            waiver_reference: None,
            evidence: "The corrected integrated range proves this finding closed.".to_owned(),
            actor: ActorRef::Agent(fixture.reviewer_id.clone()),
            created_at: now.clone(),
        })
        .collect::<Vec<_>>();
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
                range_id: range_id.clone(),
                checkpoint_id: checkpoint.id,
                review_work_unit_id: review_unit_id,
                execution_id: review_execution_id.clone(),
                actor: ActorRef::Agent(fixture.reviewer_id.clone()),
                verdict,
                report_digest: report_digest.clone(),
                created_at: now.clone(),
            },
            findings,
            resolutions: resolution_rows,
            expected_checkpoint_version: checkpoint.version,
            next_checkpoint_state: ReviewCheckpointState::Reviewed,
            blocked_code: None,
            events: Vec::new(),
        },
    )
    .await
    .expect("range report ingests");
    ExecutionRepo::update(
        &*fixture.db,
        db::UpdateExecution {
            id: review_execution_id.clone(),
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
            after_sha: None,
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("reviewer execution completes");
    (report_artifact_id, report_digest, range_id)
}

async fn complete_range_triage(
    fixture: &CycleFixture,
    report_id: &str,
    report_digest: &str,
    finding_id: &str,
) -> String {
    record_range_route(fixture, report_id, report_digest, finding_id, "correct").await;
    sqlx::query_scalar(
        "SELECT correction_work_unit_id FROM review_correction_link
         WHERE task_id = ? AND report_artifact_id = ?
         ORDER BY correction_work_unit_id LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("correction link")
}

async fn prepare_correction_execution(
    fixture: &CycleFixture,
    task_service: Arc<TaskService>,
    correction_id: &str,
) -> (String, String, Option<String>, String) {
    AgentRepo::set_paused(&*fixture.db, &fixture.implementer_id, true)
        .await
        .expect("implementer pauses for preparation-only dispatch");
    run_dispatch(fixture, task_service)
        .await
        .expect("dispatcher prepares the correction");
    let paused_executions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM execution
         WHERE task_id = ? AND work_unit_id = ? AND status IN ('running', 'completed')",
    )
    .bind(&fixture.task_id)
    .bind(correction_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("paused correction executions");
    assert_eq!(
        paused_executions, 0,
        "a paused implementer must not receive a correction Execution during preparation"
    );
    AgentRepo::set_paused(&*fixture.db, &fixture.implementer_id, false)
        .await
        .expect("implementer resumes");
    let correction_group = WorkspaceRepo::get_group_by_work_unit_id(&*fixture.db, correction_id)
        .await
        .expect("correction group lookup")
        .expect("dispatcher prepared the correction WorkspaceGroup");
    let correction_workspace =
        WorkUnitWorkspaceRepo::list_by_work_unit_id(&*fixture.db, correction_id)
            .await
            .expect("correction workspaces")
            .into_iter()
            .find(|workspace| workspace.repo_id == fixture.repo_id)
            .expect("correction workspace");
    let task = TaskRepo::get_by_id(&*fixture.db, &fixture.task_id, false)
        .await
        .expect("task loads")
        .expect("task exists");
    let correction_execution: Option<String> = sqlx::query_scalar(
        "SELECT id FROM execution
         WHERE task_id = ? AND work_unit_id = ? AND status = 'running'
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(correction_id)
    .fetch_optional(fixture.db.pool())
    .await
    .expect("correction execution lookup");
    let correction_execution = if let Some(execution_id) = correction_execution {
        execution_id
    } else {
        let execution_id = new_uuid_v4();
        WorkUnitExecutionRepo::create_for_work_unit(
            &*fixture.db,
            CreateWorkUnitExecution {
                execution: CreateExecution {
                    id: execution_id.clone(),
                    task_id: fixture.task_id.clone(),
                    agent_id: Some(fixture.implementer_id.clone()),
                    actor_ref: Some(ActorRef::Agent(fixture.implementer_id.clone())),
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
                    summary: Some("correct range finding".to_owned()),
                    logs_path: None,
                    before_sha: correction_workspace.before_sha.clone(),
                    after_sha: None,
                    error: None,
                    executor_config_snapshot_json: Some(
                        authorized_agent_execution_snapshot(&fixture.db, &fixture.implementer_id)
                            .await,
                    ),
                    workspace_id: Some(correction_workspace.id.clone()),
                    created_at: now_rfc3339(),
                    updated_at: now_rfc3339(),
                },
                work_unit_id: correction_id.to_owned(),
                work_unit_version: 1,
                workspace_leases: vec![CreateWorkspaceLease {
                    id: new_uuid_v4(),
                    project_id: task.project_id.clone(),
                    task_id: fixture.task_id.clone(),
                    work_unit_id: Some(correction_id.to_owned()),
                    workspace_id: Some(correction_workspace.id.clone()),
                    task_version: task.version,
                    execution_id: execution_id.clone(),
                    operation_idempotency_key: format!("workspace-lease:{correction_id}"),
                    repository_binding_id: fixture.repo_id.clone(),
                    base_ref: correction_workspace
                        .before_sha
                        .clone()
                        .expect("correction base"),
                    role: "worker".to_owned(),
                    capabilities_json: "[\"repository_write\"]".to_owned(),
                    assigned_principal_type: "agent".to_owned(),
                    assigned_principal_id: fixture.implementer_id.clone(),
                    capability_profile_revision: "forge.capability-profile/v1".to_owned(),
                    capability_profile_digest:
                        "sha256:eeb061a14ab862e1a7b16989ef637293ba538f46122ff28b30313d330dbae4a8"
                            .to_owned(),
                    issuing_principal_type: "system".to_owned(),
                    issuing_principal_id: "task-service-scheduler".to_owned(),
                    issued_at: now_rfc3339(),
                    expires_at: "2099-01-01T00:00:00.000Z".to_owned(),
                    created_at: now_rfc3339(),
                    updated_at: now_rfc3339(),
                }],
            },
            event(
                "execution.started",
                "execution",
                &execution_id,
                &fixture.task_id,
                &ActorRef::Agent(fixture.implementer_id.clone()),
            ),
        )
        .await
        .expect("correction Execution admits");
        execution_id
    };
    let _ = correction_group;
    (
        correction_workspace.id,
        correction_workspace.worktree_path,
        correction_workspace.before_sha,
        correction_execution,
    )
}

#[allow(clippy::too_many_arguments)]
async fn complete_correction_result(
    fixture: &CycleFixture,
    task_service: Arc<TaskService>,
    correction_id: &str,
    execution_id: &str,
    workspace_id: &str,
    before_sha: Option<String>,
    file: &str,
    content: &str,
    message: &str,
) -> String {
    let worktree_path: String =
        sqlx::query_scalar("SELECT worktree_path FROM workspace WHERE id = ?")
            .bind(workspace_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("correction worktree path");
    let correction_sha = commit_file(Path::new(&worktree_path), file, content, message);
    ExecutionRepo::record_repository_results(
        &*fixture.db,
        execution_id,
        &[db::ExecutionRepositoryResult {
            execution_id: execution_id.to_owned(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            workspace_id: workspace_id.to_owned(),
            before_sha,
            after_sha: Some(correction_sha.clone()),
            snapshot_digest: None,
            created_at: now_rfc3339(),
        }],
    )
    .await
    .expect("correction result records");
    ExecutionRepo::update(
        &*fixture.db,
        db::UpdateExecution {
            id: execution_id.to_owned(),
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
            after_sha: Some(Some(correction_sha.clone())),
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("correction execution completes");
    let completed = task_service
        .complete_coordination_delivery_for_execution(execution_id)
        .await
        .expect("correction auto-completes through the existing service")
        .expect("correction completion is eligible");
    assert_eq!(completed.status, WorkUnitStatus::Completed);
    assert_eq!(completed.id, correction_id);
    correction_sha
}

#[allow(clippy::too_many_arguments)]
async fn execute_correction(
    fixture: &CycleFixture,
    task_service: Arc<TaskService>,
    correction_id: &str,
    execution_id: &str,
    workspace_id: &str,
    before_sha: Option<String>,
    file: &str,
    content: &str,
    message: &str,
) -> (String, String) {
    let correction_sha = complete_correction_result(
        fixture,
        Arc::clone(&task_service),
        correction_id,
        execution_id,
        workspace_id,
        before_sha,
        file,
        content,
        message,
    )
    .await;
    run_dispatcher_check(fixture, task_service)
        .await
        .expect("dispatcher integrates the correction");
    let receipt: (String, String, String) = sqlx::query_as(
        "SELECT source_kind, source_id, source_digest
         FROM work_unit_auto_integration_receipt
         WHERE task_id = ? AND work_unit_id = ? AND state = 'succeeded'",
    )
    .bind(&fixture.task_id)
    .bind(correction_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("succeeded automatic integration receipt");
    assert_eq!(receipt.0, "range_correction");
    let integration: (String, Option<String>) = sqlx::query_as(
        "SELECT id, target_after_sha FROM work_unit_repository_integration
         WHERE task_id = ? AND work_unit_id = ? AND outcome = 'success'
         ORDER BY started_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(correction_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("correction integration");
    assert_eq!(integration.1.as_deref(), Some(correction_sha.as_str()));
    let source_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM work_unit_range_correction_source
         WHERE task_id = ? AND work_unit_id = ? AND source_digest = ?",
    )
    .bind(&fixture.task_id)
    .bind(correction_id)
    .bind(&receipt.2)
    .fetch_one(fixture.db.pool())
    .await
    .expect("source row count");
    assert_eq!(source_count, 1);
    (correction_sha, integration.0)
}

async fn normal_integration_after_correction(
    fixture: &CycleFixture,
    before_sha: &str,
) -> (String, String) {
    normal_integration_change(
        fixture,
        before_sha,
        "later.txt",
        "later normal integration\n",
    )
    .await
}

async fn normal_integration_change(
    fixture: &CycleFixture,
    before_sha: &str,
    file: &str,
    content: &str,
) -> (String, String) {
    normal_integration_result(fixture, before_sha, file, content, false).await
}

async fn normal_integration_result(
    fixture: &CycleFixture,
    before_sha: &str,
    file: &str,
    content: &str,
    conflict: bool,
) -> (String, String) {
    let now = now_rfc3339();
    let owner = ActorRef::Human(fixture.owner_id.clone());
    let task = TaskRepo::get_by_id(&*fixture.db, &fixture.task_id, false)
        .await
        .expect("task loads for normal integration")
        .expect("task exists for normal integration");
    let work_unit_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*fixture.db,
        CreateWorkUnit {
            id: work_unit_id.clone(),
            task_id: fixture.task_id.clone(),
            parent_work_unit_id: None,
            title: "Normal integration after correction".to_owned(),
            scope: "Advance the integrated repository after the correction".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(ActorRef::Agent(fixture.implementer_id.clone())),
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
    .expect("normal WorkUnit inserts");
    let later_path = fixture
        .workspace_root
        .path()
        .join(format!("later-{work_unit_id}"));
    let later_branch = format!("later/{}-{work_unit_id}", fixture.task_id);
    let output = std::process::Command::new("git")
        .args([
            "worktree",
            "add",
            "-b",
            &later_branch,
            later_path.to_string_lossy().as_ref(),
            before_sha,
        ])
        .current_dir(fixture.repo_dir.path())
        .output()
        .expect("normal worktree command");
    assert!(
        output.status.success(),
        "normal worktree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let group = WorkspaceRepo::create_group_for_work_unit(
        &*fixture.db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.clone(),
            root_path: fixture
                .workspace_root
                .path()
                .join(format!("later-group-{work_unit_id}"))
                .to_string_lossy()
                .into_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("normal WorkspaceGroup creates");
    let workspace_id = WorkUnitWorkspaceRepo::create_for_work_unit(
        &*fixture.db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: new_uuid_v4(),
                task_id: fixture.task_id.clone(),
                repo_id: fixture.repo_id.clone(),
                worktree_path: later_path.to_string_lossy().into_owned(),
                branch: later_branch.clone(),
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
    .expect("normal Workspace creates")
    .id;
    let execution_id = new_uuid_v4();
    WorkUnitExecutionRepo::create_for_work_unit(
        &*fixture.db,
        CreateWorkUnitExecution {
            execution: CreateExecution {
                id: execution_id.clone(),
                task_id: fixture.task_id.clone(),
                agent_id: Some(fixture.implementer_id.clone()),
                actor_ref: Some(ActorRef::Agent(fixture.implementer_id.clone())),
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
                    authorized_agent_execution_snapshot(&fixture.db, &fixture.implementer_id).await,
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
                assigned_principal_id: fixture.implementer_id.clone(),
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
            &ActorRef::Agent(fixture.implementer_id.clone()),
        ),
    )
    .await
    .expect("normal Execution admits");
    let later_head = commit_file(
        &later_path,
        file,
        content,
        "normal integration after correction",
    );
    ExecutionRepo::record_repository_results(
        &*fixture.db,
        &execution_id,
        &[db::ExecutionRepositoryResult {
            execution_id: execution_id.clone(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.repo_id.clone(),
            workspace_id: workspace_id.clone(),
            before_sha: Some(before_sha.to_owned()),
            after_sha: Some(later_head.clone()),
            snapshot_digest: None,
            created_at: now.clone(),
        }],
    )
    .await
    .expect("normal repository result records");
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
            after_sha: Some(Some(later_head.clone())),
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("normal Execution completes");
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
    .expect("normal WorkUnit completes");
    let target = WorkspaceRepo::get_by_id(&*fixture.db, &fixture.integration_workspace_id)
        .await
        .unwrap()
        .unwrap();
    let target_before = git(Path::new(&target.worktree_path), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    if conflict {
        let merge = std::process::Command::new("git")
            .current_dir(&target.worktree_path)
            .args(["merge", "--no-ff", "--no-commit", &later_head])
            .output()
            .unwrap();
        assert_eq!(
            merge.status.code(),
            Some(1),
            "second recovery source must have a real content conflict"
        );
        git(Path::new(&target.worktree_path), &["merge", "--abort"]);
    }
    let conflict_metadata =
        conflict.then(|| serde_json::json!({"kind":"merge_conflict"}).to_string());
    let parent = WorkUnitRepo::begin_integration(
        &*fixture.db,
        CreateWorkUnitIntegration {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.clone(),
            execution_id: execution_id.clone(),
            source_workspace_id: workspace_id.clone(),
            source_branch: later_branch.clone(),
            source_sha: later_head.clone(),
            target_workspace_id: fixture.integration_workspace_id.clone(),
            target_branch: fixture.integration_branch.clone(),
            target_before_sha: target_before.clone(),
            operation_idempotency_key: format!(
                "normal-after-correction:{}:{work_unit_id}",
                fixture.task_id
            ),
            started_at: now.clone(),
            created_at: now.clone(),
        },
        event(
            "work_unit.integration_started",
            "work_unit",
            &work_unit_id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("normal integration begins");
    let child = WorkUnitRepositoryIntegrationRepo::create(
        &*fixture.db,
        db::CreateWorkUnitRepositoryIntegration {
            id: new_uuid_v4(),
            work_unit_integration_id: parent.record.id.clone(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.clone(),
            execution_id: execution_id.clone(),
            repository_set_revision: fixture.repository_set_revision,
            repo_id: fixture.repo_id.clone(),
            source_workspace_id: workspace_id.clone(),
            source_branch: later_branch,
            source_sha: later_head.clone(),
            target_workspace_id: fixture.integration_workspace_id.clone(),
            target_branch: fixture.integration_branch.clone(),
            target_before_sha: target_before.clone(),
            started_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("normal repository integration begins");
    let child = WorkUnitRepositoryIntegrationRepo::transition(
        &*fixture.db,
        &child.id,
        child.version,
        if conflict {
            db::WorkUnitRepositoryIntegrationOutcome::Conflict
        } else {
            db::WorkUnitRepositoryIntegrationOutcome::Success
        },
        if conflict { None } else { Some(&later_head) },
        conflict_metadata.as_deref(),
        Some(&now),
        &now,
    )
    .await
    .expect("normal repository integration succeeds");
    WorkUnitRepo::record_integration(
        &*fixture.db,
        db::RecordWorkUnitIntegration {
            id: parent.record.id.clone(),
            expected_version: parent.record.version,
            outcome: if conflict {
                db::WorkUnitIntegrationOutcome::Conflict
            } else {
                db::WorkUnitIntegrationOutcome::Success
            },
            target_after_sha: if conflict {
                None
            } else {
                Some(later_head.clone())
            },
            conflict_metadata_json: conflict_metadata,
            finished_at: now.clone(),
            updated_at: now.clone(),
        },
        event(
            if conflict {
                "work_unit.integration_conflicted"
            } else {
                "work_unit.integration_succeeded"
            },
            "work_unit",
            &work_unit_id,
            &fixture.task_id,
            &owner,
        ),
    )
    .await
    .expect("normal integration succeeds");
    (later_head, child.id)
}

async fn coverage_status_at(fixture: &CycleFixture, head: &str) -> ReviewCoverageStatus {
    ReviewCoverageService::new(
        Arc::clone(&fixture.db),
        fixture.workspace_root.path().to_path_buf(),
    )
    .compute(&fixture.task_id, &fixture.repo_id, Some(head))
    .await
    .expect("canonical coverage computes")
    .status
}

async fn barrier_blocks_dependent(fixture: &CycleFixture) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM review_plan_checkpoint_candidate_barrier
             WHERE task_id = ? AND work_unit_id = ? AND reviewed_pass = 0
         )",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.dependent_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("dependent barrier reads")
}

async fn frozen_input_finding_ids(fixture: &CycleFixture, checkpoint_id: &str) -> Vec<String> {
    let review_units =
        ReviewCheckpointRepo::list_checkpoint_review_work_unit_ids(&*fixture.db, checkpoint_id)
            .await
            .expect("checkpoint review units");
    let review_unit = review_units
        .first()
        .expect("checkpoint has a review WorkUnit");
    ReviewCheckpointRepo::get_work_unit_review_range(&*fixture.db, review_unit)
        .await
        .expect("frozen review range loads")
        .expect("frozen review range exists")
        .input_findings
        .into_iter()
        .map(|finding| finding.finding_id)
        .collect()
}

async fn queue_and_activate_recheck(fixture: &CycleFixture, report_id: &str) -> ReviewCheckpoint {
    let report = ReviewRangeReportRepo::get_review_range_report(&*fixture.db, report_id)
        .await
        .expect("review report loads")
        .expect("review report exists");
    let scheduler = ReviewScheduler::new(
        Arc::clone(&fixture.db),
        fixture.workspace_root.path().to_path_buf(),
    );
    let queued = scheduler
        .recheck_input(&report, &now_rfc3339())
        .await
        .expect("recheck input builds");
    let checkpoint_id = queued.checkpoint.id.clone();
    ReviewCheckpointRepo::upsert_queued_review_checkpoint(&*fixture.db, queued)
        .await
        .expect("recheck queues");
    scheduler
        .reconcile_task(&fixture.task_id)
        .await
        .expect("recheck activates through the scheduler");
    ReviewCheckpointRepo::get_review_checkpoint(&*fixture.db, &checkpoint_id)
        .await
        .expect("recheck checkpoint reloads")
        .expect("recheck checkpoint exists")
}

async fn run_dispatch(
    fixture: &CycleFixture,
    task_service: Arc<TaskService>,
) -> services::Result<()> {
    let dispatcher = TaskDispatcher::new(
        Arc::clone(&fixture.db),
        Arc::new(EventBus::new(32)),
        task_service,
    );
    dispatcher.dispatch_task_once(&fixture.task_id).await?;
    Ok(())
}

async fn run_dispatcher_check(
    fixture: &CycleFixture,
    task_service: Arc<TaskService>,
) -> services::Result<()> {
    let dispatcher = TaskDispatcher::new(
        Arc::clone(&fixture.db),
        Arc::new(EventBus::new(32)),
        task_service,
    );
    dispatcher.check_once().await?;
    Ok(())
}

fn task_service(fixture: &CycleFixture) -> TaskService {
    TaskService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(32)))
        .with_workspace_root(fixture.workspace_root.path().to_path_buf())
        .with_repo_cache_locks(Arc::new(RepoCacheLockManager::new()))
        .with_workspace_exec_locks(Arc::new(WorkspaceExecutionLockManager::new()))
}

fn work_unit_service(fixture: &CycleFixture) -> WorkUnitService {
    WorkUnitService::new(
        Arc::clone(&fixture.db),
        Arc::new(EventBus::new(32)),
        fixture.workspace_root.path().to_path_buf(),
        Arc::new(RepoCacheLockManager::new()),
        Arc::new(WorkspaceExecutionLockManager::new()),
    )
}

async fn insert_range_triage_request(
    fixture: &CycleFixture,
    report_id: &str,
    report_digest: &str,
) -> (String, String) {
    insert_range_triage_request_inner(fixture, report_id, report_digest, None).await
}

async fn insert_range_triage_request_inner(
    fixture: &CycleFixture,
    report_id: &str,
    report_digest: &str,
    repair_event: Option<db::DomainEvent>,
) -> (String, String) {
    let repair_only = repair_event.is_some();
    let now = now_rfc3339();
    let coordinator_id = new_uuid_v4();
    AgentRepo::create(
        &*fixture.db,
        CreateAgent {
            id: coordinator_id.clone(),
            name: "Cycle coordinator".to_owned(),
            description: None,
            executor_type: "shell".to_owned(),
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: "[]".to_owned(),
            config_json: "{}".to_owned(),
            credential_ref: None,
            daemon_id: None,
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id: Some(fixture.owner_id.clone()),
            visibility: "account".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("coordinator inserts");
    let coordinator_role = match TaskRoleRepo::get_by_task_and_role(&*fixture.db, &fixture.task_id, "coordinator").await.expect("coordinator role lookup") {
        Some(role) => role,
        None => TaskRoleRepo::create_with_configuration(&*fixture.db, CreateTaskRole {
            id: new_uuid_v4(), task_id: fixture.task_id.clone(), role: "coordinator".to_owned(),
            coordination_mode: Some(CoordinationMode::Independent), policy_json: "{}".to_owned(),
            created_at: now.clone(), updated_at: now.clone(),
        }, r#"{"schema_version":1,"display_label":null,"capabilities":["orchestration"],"rework":null}"#).await.expect("coordinator role inserts"),
    };
    RoleMembershipRepo::add(
        &*fixture.db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: coordinator_role.id.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: coordinator_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("exact coordinator membership inserts");
    let envelope = serde_json::json!({
        "schema_version": 1,
        "max_work_units": 8,
        "allow_new_task_roles": false,
        "allow_membership_changes": false,
        "allow_capability_changes": false,
        "allow_repository_write": true,
        "allow_external_actions": false,
        "allow_integration": true,
        "allow_merge": false,
        "allowed_review_roles": ["reviewer"],
        "require_independent_review": true,
        "orchestrator_reviews_findings": true
    });
    sqlx::query(
        "UPDATE task_coordination
         SET mode = 'prepare_and_execute', coordinator_task_role_id = ?,
             coordinator_actor_kind = 'agent', coordinator_actor_id = ?,
             authorization_version = 1, team_snapshot_json = '{}',
             team_digest = ?, envelope_json = ?, envelope_digest = ?,
             requested_by = ?, team_stale = 0, updated_at = ?
         WHERE task_id = ?",
    )
    .bind(&coordinator_role.id)
    .bind(&coordinator_id)
    .bind(digest('5'))
    .bind(envelope.to_string())
    .bind(digest('6'))
    .bind(&fixture.owner_id)
    .bind(&now)
    .bind(&fixture.task_id)
    .execute(fixture.db.pool())
    .await
    .expect("coordination updates");
    let coordinator_role = TaskRoleRepo::get_by_id(&*fixture.db, &coordinator_role.id)
        .await
        .expect("current coordinator role reads")
        .expect("current coordinator role exists");
    let source_event = if let Some(event) = repair_event {
        event
    } else {
        db::DomainEventRepo::append_event(
            &*fixture.db,
            event(
                "task.updated",
                "task",
                &fixture.task_id,
                &fixture.task_id,
                &ActorRef::Human(fixture.owner_id.clone()),
            ),
        )
        .await
        .expect("coordinator source event appends")
    };
    let wake_id = new_uuid_v4();
    db::OrchestratorWakeRepo::admit_orchestrator_wake(
        &*fixture.db,
        db::CreateOrchestratorWake {
            id: wake_id.clone(),
            event_id: source_event.id.clone(),
            event_sequence: source_event.sequence,
            task_id: fixture.task_id.clone(),
            task_role_id: coordinator_role.id.clone(),
            coordination_mode: coordinator_role.coordination_mode,
            actor_kind: ActorKind::Agent,
            actor_id: coordinator_id.clone(),
            work_unit_id: None,
            correlation_id: source_event.correlation_id.clone(),
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 2,
            policy_digest: "808c5823a10b01365d979b93bf455b79b95fd8a3fe7802403d7de9e61fe404d5"
                .to_owned(),
            task_role_version: coordinator_role.version,
            task_role_policy_json: coordinator_role.policy_json.clone(),
            coordination_request_id: None,
            available_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("exact coordinator wake admits");
    let lease_owner = "range-correction-cycle";
    let claimed = db::OrchestratorWakeRepo::claim_orchestrator_wake(
        &*fixture.db,
        db::ClaimOrchestratorWake {
            lease_owner: lease_owner.to_owned(),
            now: now.clone(),
            leased_until: "2099-01-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .expect("coordinator wake claims")
    .expect("coordinator wake exists");
    assert_eq!(claimed.id, wake_id);
    let coordinator_execution_id = new_uuid_v4();
    let attempt = db::OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        &*fixture.db,
        db::ReserveOrchestratorWakeExecution {
            wake_id: wake_id.clone(),
            lease_owner: lease_owner.to_owned(),
            execution_id: coordinator_execution_id.clone(),
            now: now.clone(),
        },
    )
    .await
    .expect("coordinator attempt reserves");
    ExecutionRepo::create_orchestrator_execution(
        &*fixture.db,
        CreateExecution {
            id: coordinator_execution_id.clone(),
            task_id: fixture.task_id.clone(),
            agent_id: Some(coordinator_id.clone()),
            actor_ref: Some(ActorRef::Agent(coordinator_id.clone())),
            role: "coordinator".to_owned(),
            status: ExecutionStatus::Completed,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            harness_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some("{}".to_owned()),
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some("{}".to_owned()),
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &wake_id,
        attempt.attempt_number,
        lease_owner,
        event(
            "execution.started",
            "execution",
            &coordinator_execution_id,
            &fixture.task_id,
            &ActorRef::Agent(coordinator_id.clone()),
        ),
    )
    .await
    .expect("coordinator execution inserts");
    db::OrchestratorWakeRepo::transition_orchestrator_wake_execution(
        &*fixture.db,
        db::TransitionOrchestratorWakeExecution {
            wake_id: wake_id.clone(),
            attempt_number: attempt.attempt_number,
            execution_id: coordinator_execution_id.clone(),
            lease_owner: Some(lease_owner.to_owned()),
            expected_state: Some("reserved".to_owned()),
            state: "completed".to_owned(),
            last_error: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("completed fixture attempt records");
    db::OrchestratorWakeRepo::transition_orchestrator_wake(
        &*fixture.db,
        db::TransitionOrchestratorWake {
            id: wake_id,
            expected_state: Some(db::OrchestratorWakeState::Leased),
            lease_owner: Some(lease_owner.to_owned()),
            state: db::OrchestratorWakeState::Completed,
            available_at: None,
            current_attempt: Some(None),
            last_error: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("completed fixture wake records");
    if repair_only {
        return (String::new(), coordinator_execution_id);
    }
    let review_producer_execution_id: String = sqlx::query_scalar(
        "SELECT execution_id FROM review_range_report WHERE report_artifact_id = ?",
    )
    .bind(report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("report producer");
    let request_id = new_uuid_v4();
    let task_version: i64 = sqlx::query_scalar("SELECT version FROM task WHERE id=?")
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("Task version reads");
    let brief = serde_json::to_string(&services::CoordinationBrief {
        objective: "Triage the exact range report".to_owned(),
        constraints: None,
        acceptance_criteria: Vec::new(),
        context: Some(
            serde_json::json!({
                "authorization_version": 1, "task_version": task_version,
                "team_digest": digest('5'), "envelope_digest": digest('6'),
                "review_report_artifact_id": report_id, "review_report_digest": report_digest,
            })
            .to_string(),
        ),
    })
    .expect("typed review brief uses the public context-string contract");
    sqlx::query(
        "INSERT INTO task_coordination_request (
             id, task_id, authorization_version, mode, brief_json, objective_digest,
             request_digest, idempotency_key, state, wake_id, execution_id,
             plan_artifact_id, failure_code, failure_message, version, created_at,
             updated_at, completed_at, kind, review_report_artifact_id,
             review_report_digest, review_producer_execution_id, source_subject_kind,
             source_subject_id, source_subject_digest, resumes_request_id
         ) VALUES (?, ?, 1, 'prepare_and_execute', ?, ?, ?, ?, 'requested', NULL, ?,
                   NULL, NULL, NULL, 1, ?, ?, NULL, 'review_findings', ?, ?, ?,
                   NULL, NULL, NULL, NULL)",
    )
    .bind(&request_id)
    .bind(&fixture.task_id)
    .bind(&brief)
    .bind(digest('7'))
    .bind(digest('8'))
    .bind(format!("review-findings-cycle:{report_id}"))
    .bind(&coordinator_execution_id)
    .bind(&now)
    .bind(&now)
    .bind(report_id)
    .bind(report_digest)
    .bind(review_producer_execution_id)
    .execute(fixture.db.pool())
    .await
    .expect("coordination request inserts");
    sqlx::query(
        "UPDATE task_coordination_request SET state = 'running', updated_at = ? WHERE id = ?",
    )
    .bind(&now)
    .bind(&request_id)
    .execute(fixture.db.pool())
    .await
    .expect("coordination request starts");
    let current: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM review_range_correction_request_current WHERE request_id=?",
    )
    .bind(&request_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("current correction authority reads");
    assert_eq!(
        current, 1,
        "the fixture requires real current coordinator authority and a pinned brief"
    );
    (request_id, coordinator_execution_id)
}

#[tokio::test]
async fn range_correction_cycle_integrates_and_releases_the_dependent() {
    let fixture = fixture().await;
    let (first_report_id, first_report_digest, _) = publish_range_review(
        &fixture,
        &fixture.base_commit,
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R1", ReviewFindingSeverity::P1)),
        &[],
    )
    .await;
    let first_finding_id: String = sqlx::query_scalar(
        "SELECT id FROM review_finding WHERE report_artifact_id = ? ORDER BY ordinal LIMIT 1",
    )
    .bind(&first_report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("first finding id");
    let correction_id = complete_range_triage(
        &fixture,
        &first_report_id,
        &first_report_digest,
        &first_finding_id,
    )
    .await;
    let correction: (String, String) =
        sqlx::query_as("SELECT assigned_actor_kind, assigned_actor_id FROM work_unit WHERE id = ?")
            .bind(&correction_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("correction WorkUnit");
    assert_eq!(correction.0, "agent");
    assert_eq!(correction.1, fixture.implementer_id);

    let task_service = Arc::new(task_service(&fixture));
    let (correction_workspace_id, _, correction_base, correction_execution_id) =
        prepare_correction_execution(&fixture, Arc::clone(&task_service), &correction_id).await;
    assert_eq!(
        correction_base.as_deref(),
        Some(fixture.boundary_head.as_str())
    );
    let (correction_sha, correction_integration_id) = execute_correction(
        &fixture,
        Arc::clone(&task_service),
        &correction_id,
        &correction_execution_id,
        &correction_workspace_id,
        correction_base,
        "boundary.txt",
        "boundary corrected one\n",
        "correct first range finding",
    )
    .await;

    let scheduler = ReviewScheduler::new(
        Arc::clone(&fixture.db),
        fixture.workspace_root.path().to_path_buf(),
    );
    scheduler
        .reconcile_task(&fixture.task_id)
        .await
        .expect("corrected range schedules");
    let corrected_checkpoint: (String, String, Option<String>) = sqlx::query_as(
        "SELECT id, state, base_commit FROM review_checkpoint
         WHERE task_id = ? AND repo_id = ? AND head_commit = ?
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(&correction_sha)
    .fetch_one(fixture.db.pool())
    .await
    .expect("corrected checkpoint exists");
    assert!(matches!(
        corrected_checkpoint.1.as_str(),
        "queued" | "pending" | "in_review"
    ));
    assert_eq!(
        corrected_checkpoint.2.as_deref(),
        Some(fixture.base_commit.as_str())
    );
    assert_eq!(
        frozen_input_finding_ids(&fixture, &corrected_checkpoint.0).await,
        vec![first_finding_id.clone()]
    );

    // A pass without an explicit resolution leaves the old P1 blocking. This
    // is the exact contract the canonical coverage engine and V193 enforce.
    let (first_pass_id, _, _) = publish_range_review(
        &fixture,
        &fixture.base_commit,
        &correction_sha,
        &correction_integration_id,
        ReviewVerdict::Pass,
        None,
        &[],
    )
    .await;
    assert_eq!(
        coverage_status_at(&fixture, &correction_sha).await,
        ReviewCoverageStatus::FindingsOpen
    );
    assert!(barrier_blocks_dependent(&fixture).await);
    let blocked_preflight =
        TaskLifecycleService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(32)))
            .launch_preflight(&fixture.task_id)
            .await
            .expect("blocked preflight succeeds");
    let blocked_dependent = blocked_preflight
        .work_units
        .iter()
        .find(|unit| unit.work_unit_id == fixture.dependent_id)
        .expect("dependent appears in blocked preflight");
    assert_eq!(blocked_dependent.state, "awaiting_review_checkpoint");
    assert!(!blocked_dependent.readiness.runnable);

    // A normal independent recheck freezes the still-open finding through the
    // scheduler, not through a raw ledger edit.
    let recheck = queue_and_activate_recheck(&fixture, &first_pass_id).await;
    assert_eq!(recheck.head_commit, correction_sha);
    assert_eq!(recheck.attempt, 2);
    assert_eq!(recheck.state, ReviewCheckpointState::Pending);
    assert_eq!(
        recheck.base_commit.as_deref(),
        Some(fixture.base_commit.as_str())
    );
    assert_eq!(
        frozen_input_finding_ids(&fixture, &recheck.id).await,
        vec![first_finding_id.clone()]
    );

    // The next report explicitly resolves the frozen P1 and raises the next
    // bounded finding, producing the second correction and its exact chain.
    let (second_report_id, second_report_digest, _) = publish_range_review(
        &fixture,
        &fixture.base_commit,
        &correction_sha,
        &correction_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R2", ReviewFindingSeverity::P1)),
        &[(first_finding_id.clone(), ReviewResolutionOutcome::Fixed)],
    )
    .await;
    let second_finding_id: String = sqlx::query_scalar(
        "SELECT id FROM review_finding WHERE report_artifact_id = ? ORDER BY ordinal LIMIT 1",
    )
    .bind(&second_report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("second finding id");
    assert_ne!(second_finding_id, first_finding_id);
    let first_resolution_report: Option<String> = sqlx::query_scalar(
        "SELECT report_artifact_id FROM review_finding_resolution
         WHERE task_id = ? AND finding_id = ?",
    )
    .bind(&fixture.task_id)
    .bind(&first_finding_id)
    .fetch_optional(fixture.db.pool())
    .await
    .expect("first finding resolution report");
    assert_eq!(
        first_resolution_report.as_deref(),
        Some(second_report_id.as_str())
    );
    assert_eq!(
        coverage_status_at(&fixture, &correction_sha).await,
        ReviewCoverageStatus::FindingsOpen
    );
    assert!(barrier_blocks_dependent(&fixture).await);
    let second_correction_id = complete_range_triage(
        &fixture,
        &second_report_id,
        &second_report_digest,
        &second_finding_id,
    )
    .await;
    assert_ne!(second_correction_id, correction_id);
    let (second_workspace_id, _, second_base, second_execution_id) =
        prepare_correction_execution(&fixture, Arc::clone(&task_service), &second_correction_id)
            .await;
    assert_eq!(second_base.as_deref(), Some(correction_sha.as_str()));
    let (second_correction_sha, second_integration_id) = execute_correction(
        &fixture,
        Arc::clone(&task_service),
        &second_correction_id,
        &second_execution_id,
        &second_workspace_id,
        second_base,
        "boundary.txt",
        "boundary corrected two\n",
        "correct second range finding",
    )
    .await;
    scheduler
        .reconcile_task(&fixture.task_id)
        .await
        .expect("repeated correction range schedules");
    let repeated_checkpoint: (String, String, Option<String>) = sqlx::query_as(
        "SELECT id, state, base_commit FROM review_checkpoint
         WHERE task_id = ? AND repo_id = ? AND head_commit = ?
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(&second_correction_sha)
    .fetch_one(fixture.db.pool())
    .await
    .expect("repeated corrected checkpoint exists");
    assert!(matches!(
        repeated_checkpoint.1.as_str(),
        "queued" | "pending" | "in_review"
    ));
    assert_eq!(
        repeated_checkpoint.2.as_deref(),
        Some(fixture.base_commit.as_str())
    );
    assert_eq!(
        frozen_input_finding_ids(&fixture, &repeated_checkpoint.0).await,
        vec![second_finding_id.clone()]
    );

    // Resolving the latest frozen finding releases the exact plan barrier.
    publish_range_review(
        &fixture,
        &fixture.base_commit,
        &second_correction_sha,
        &second_integration_id,
        ReviewVerdict::Pass,
        None,
        &[(second_finding_id.clone(), ReviewResolutionOutcome::Fixed)],
    )
    .await;
    assert_eq!(
        coverage_status_at(&fixture, &second_correction_sha).await,
        ReviewCoverageStatus::Satisfied
    );
    assert!(!barrier_blocks_dependent(&fixture).await);
    let resolved: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM review_finding_resolution
         WHERE task_id = ? AND finding_id IN (?, ?)",
    )
    .bind(&fixture.task_id)
    .bind(&first_finding_id)
    .bind(&second_finding_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("persisted resolutions count");
    assert_eq!(resolved, 2);

    let preflight = TaskLifecycleService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(32)))
        .launch_preflight(&fixture.task_id)
        .await
        .expect("preflight succeeds");
    let dependent = preflight
        .work_units
        .iter()
        .find(|unit| unit.work_unit_id == fixture.dependent_id)
        .expect("dependent appears in preflight");
    assert_eq!(dependent.state, "ready");
    work_unit_service(&fixture)
        .readiness(
            services::CollaborationActorSource::Human(fixture.owner_id.clone()),
            &fixture.dependent_id,
        )
        .await
        .expect("dependent readiness")
        .runnable
        .then_some(())
        .expect("dependent is runnable after the corrected range passes");
    let _ = (
        &fixture.boundary_workspace_id,
        &fixture.boundary_branch,
        &fixture.plan_artifact_id,
        fixture.policy_revision,
        &fixture.repo_dir,
        &fixture.integration_branch,
    );
}

#[tokio::test]
async fn newer_failing_review_after_integration_requests_the_next_correction() {
    let fixture = fixture().await;
    let (first_report_id, first_report_digest, _) = publish_range_review(
        &fixture,
        &fixture.base_commit,
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R1", ReviewFindingSeverity::P1)),
        &[],
    )
    .await;
    let first_finding_id: String = sqlx::query_scalar(
        "SELECT id FROM review_finding WHERE report_artifact_id = ? ORDER BY ordinal LIMIT 1",
    )
    .bind(&first_report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("first finding id");
    let first_correction_id = complete_range_triage(
        &fixture,
        &first_report_id,
        &first_report_digest,
        &first_finding_id,
    )
    .await;
    let task_service = Arc::new(task_service(&fixture));
    let (first_workspace_id, _, first_base, first_execution_id) =
        prepare_correction_execution(&fixture, Arc::clone(&task_service), &first_correction_id)
            .await;
    let (integrated_head, first_integration_id) = execute_correction(
        &fixture,
        Arc::clone(&task_service),
        &first_correction_id,
        &first_execution_id,
        &first_workspace_id,
        first_base,
        "boundary.txt",
        "first correction integrated\n",
        "integrate the first correction before the newer review",
    )
    .await;

    // The prior correction is integrated, so ownership is released. A genuinely
    // newer failing review at that integrated head may create the next correction.
    let scheduler = ReviewScheduler::new(
        Arc::clone(&fixture.db),
        fixture.workspace_root.path().to_path_buf(),
    );
    scheduler
        .reconcile_task(&fixture.task_id)
        .await
        .expect("new integrated range freezes its unresolved findings");
    let (second_report_id, second_report_digest, _) = publish_range_review(
        &fixture,
        &fixture.base_commit,
        &integrated_head,
        &first_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R2", ReviewFindingSeverity::P1)),
        &[(first_finding_id.clone(), ReviewResolutionOutcome::Fixed)],
    )
    .await;
    let second_finding_id: String = sqlx::query_scalar(
        "SELECT id FROM review_finding WHERE report_artifact_id = ? ORDER BY ordinal LIMIT 1",
    )
    .bind(&second_report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("newer finding id");
    let second_correction_id = complete_range_triage(
        &fixture,
        &second_report_id,
        &second_report_digest,
        &second_finding_id,
    )
    .await;
    let link: (String, String) = sqlx::query_as(
        "SELECT report_artifact_id, base_commit FROM review_correction_link
         WHERE correction_work_unit_id = ? AND finding_id = ?",
    )
    .bind(&second_correction_id)
    .bind(&second_finding_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("newer correction link");
    assert_eq!(link.0, second_report_id);
    assert_eq!(
        link.1, integrated_head,
        "the newer correction starts at the exact current integrated head"
    );
    let pending: i64 = sqlx::query_scalar(
        "SELECT pending_owner FROM review_correction_ownership
         WHERE correction_work_unit_id = ? AND finding_id = ?",
    )
    .bind(&second_correction_id)
    .bind(&second_finding_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("newer correction ownership");
    assert_eq!(pending, 1);
}

#[tokio::test]
async fn later_normal_integration_keeps_the_full_correction_base() {
    let fixture = fixture().await;
    let (report_id, report_digest, _) = publish_range_review(
        &fixture,
        &fixture.base_commit,
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R1", ReviewFindingSeverity::P1)),
        &[],
    )
    .await;
    let finding_id: String = sqlx::query_scalar(
        "SELECT id FROM review_finding WHERE report_artifact_id = ? ORDER BY ordinal LIMIT 1",
    )
    .bind(&report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("finding id");
    let correction_id =
        complete_range_triage(&fixture, &report_id, &report_digest, &finding_id).await;
    let task_service = Arc::new(task_service(&fixture));
    let (correction_workspace_id, _, correction_base, correction_execution_id) =
        prepare_correction_execution(&fixture, Arc::clone(&task_service), &correction_id).await;
    assert_eq!(
        correction_base.as_deref(),
        Some(fixture.boundary_head.as_str())
    );
    let (correction_sha, _) = execute_correction(
        &fixture,
        Arc::clone(&task_service),
        &correction_id,
        &correction_execution_id,
        &correction_workspace_id,
        correction_base,
        "boundary.txt",
        "boundary corrected before normal integration\n",
        "correct range finding before normal integration",
    )
    .await;

    // A normal non-correction result advances the integrated head after the
    // correction target but before the corrected-range review is admitted.
    let (later_head, later_integration_id) =
        normal_integration_after_correction(&fixture, &correction_sha).await;
    let scheduler = ReviewScheduler::new(
        Arc::clone(&fixture.db),
        fixture.workspace_root.path().to_path_buf(),
    );
    scheduler
        .reconcile_task(&fixture.task_id)
        .await
        .expect("later normal head schedules");
    let checkpoint: (String, String, Option<String>) = sqlx::query_as(
        "SELECT id, state, base_commit FROM review_checkpoint
         WHERE task_id = ? AND repo_id = ? AND head_commit = ?
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(&later_head)
    .fetch_one(fixture.db.pool())
    .await
    .expect("later-head checkpoint exists");
    assert_eq!(checkpoint.1, "pending");
    assert_eq!(
        checkpoint.2.as_deref(),
        Some(fixture.base_commit.as_str()),
        "a later normal integration must retain the full Task review base"
    );
    assert_eq!(
        frozen_input_finding_ids(&fixture, &checkpoint.0).await,
        vec![finding_id.clone()]
    );

    publish_range_review(
        &fixture,
        &fixture.base_commit,
        &later_head,
        &later_integration_id,
        ReviewVerdict::Pass,
        None,
        &[(finding_id.clone(), ReviewResolutionOutcome::Fixed)],
    )
    .await;
    assert_eq!(
        coverage_status_at(&fixture, &later_head).await,
        ReviewCoverageStatus::Satisfied
    );
    assert!(!barrier_blocks_dependent(&fixture).await);
    let preflight = TaskLifecycleService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(32)))
        .launch_preflight(&fixture.task_id)
        .await
        .expect("preflight succeeds");
    let dependent = preflight
        .work_units
        .iter()
        .find(|unit| unit.work_unit_id == fixture.dependent_id)
        .expect("dependent appears in preflight");
    assert_eq!(dependent.state, "ready");
    work_unit_service(&fixture)
        .readiness(
            services::CollaborationActorSource::Human(fixture.owner_id.clone()),
            &fixture.dependent_id,
        )
        .await
        .expect("dependent readiness")
        .runnable
        .then_some(())
        .expect("dependent is runnable after the later full-base range passes");
}

#[tokio::test]
async fn non_correction_recheck_retains_the_frozen_range() {
    let fixture = fixture().await;
    let (report_id, _, _) = publish_range_review(
        &fixture,
        &fixture.base_commit,
        &fixture.boundary_head,
        &fixture.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R-recheck", ReviewFindingSeverity::P1)),
        &[],
    )
    .await;
    let recheck = queue_and_activate_recheck(&fixture, &report_id).await;
    assert_eq!(recheck.state, ReviewCheckpointState::Pending);
    assert_eq!(
        recheck.base_commit.as_deref(),
        Some(fixture.base_commit.as_str())
    );
    assert_eq!(recheck.head_commit, fixture.boundary_head);
}

#[tokio::test]
async fn unchanged_coverage_does_not_republish_committed_hints() {
    let fixture = fixture().await;
    let bus = Arc::new(EventBus::new(128));
    let mut receiver = bus.subscribe();
    let scheduler = ReviewScheduler::new(
        Arc::clone(&fixture.db),
        fixture.workspace_root.path().to_path_buf(),
    )
    .with_event_bus(bus);
    scheduler.reconcile_task(&fixture.task_id).await.unwrap();
    let mut first = Vec::new();
    while let Ok(hint) = receiver.try_recv() {
        if hint.event_type == "domain_event.committed" {
            let event = DomainEventRepo::get_event(&*fixture.db, &hint.entity_id)
                .await
                .unwrap()
                .unwrap();
            if event.event_type == "review.coverage_changed" {
                first.push(event.id);
            }
        }
    }
    assert!(
        !first.is_empty(),
        "the first coverage change must be delivered"
    );
    assert_eq!(
        first.iter().collect::<std::collections::HashSet<_>>().len(),
        first.len()
    );
    let revision = coverage_revision(&fixture).await;
    scheduler.reconcile_task(&fixture.task_id).await.unwrap();
    assert_eq!(coverage_revision(&fixture).await, revision);
    while let Ok(hint) = receiver.try_recv() {
        if hint.event_type == "domain_event.committed" {
            let event = DomainEventRepo::get_event(&*fixture.db, &hint.entity_id)
                .await
                .unwrap()
                .unwrap();
            assert_ne!(
                event.event_type, "review.coverage_changed",
                "unchanged coverage must not wake browsers again"
            );
        }
    }
    // Advancing the disposable fixture's projection still delivers a new revision.
    sqlx::query(
        "UPDATE task_review_coverage_state SET revision=revision+1 WHERE task_id=? AND repo_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .execute(fixture.db.pool())
    .await
    .unwrap();
    scheduler.reconcile_task(&fixture.task_id).await.unwrap();
    let mut changed = Vec::new();
    while let Ok(hint) = receiver.try_recv() {
        if hint.event_type == "domain_event.committed" {
            let event = DomainEventRepo::get_event(&*fixture.db, &hint.entity_id)
                .await
                .unwrap()
                .unwrap();
            if event.event_type == "review.coverage_changed" {
                changed.push(event.id);
            }
        }
    }
    assert!(
        !changed.is_empty(),
        "a genuinely newer revision must still be delivered"
    );
    assert!(changed.iter().all(|id| !first.contains(id)));
}

#[tokio::test]
async fn integration_recovery_reconciles_real_conflict_and_requires_review_before_release() {
    let f = fixture().await;
    let (report, report_digest, _) = publish_range_review(
        &f,
        &f.base_commit,
        &f.boundary_head,
        &f.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("recovery", ReviewFindingSeverity::P1)),
        &[],
    )
    .await;
    let finding: String =
        sqlx::query_scalar("SELECT id FROM review_finding WHERE report_artifact_id=?")
            .bind(&report)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    let original = complete_range_triage(&f, &report, &report_digest, &finding).await;
    let task_service = Arc::new(task_service(&f));
    let (source_workspace, _, base, execution) =
        prepare_correction_execution(&f, task_service.clone(), &original).await;
    let target = WorkspaceRepo::get_by_id(&*f.db, &f.integration_workspace_id)
        .await
        .unwrap()
        .unwrap();
    let (later, _) =
        normal_integration_change(&f, &f.boundary_head, "boundary.txt", "later Task change\n")
            .await;
    git(
        Path::new(&target.worktree_path),
        &["merge", "--ff-only", &later],
    );
    let source = complete_correction_result(
        &f,
        task_service.clone(),
        &original,
        &execution,
        &source_workspace,
        base,
        "boundary.txt",
        "original correction\n",
        "original correction",
    )
    .await;
    let units = Arc::new(work_unit_service(&f));
    let conflict = units
        .integrate(
            services::CollaborationActorSource::Human(f.owner_id.clone()),
            &original,
            &execution,
            "original-conflict",
        )
        .await
        .unwrap();
    assert!(conflict.items.iter().any(|r| r.outcome == "conflict"));
    assert_eq!(
        git(Path::new(&target.worktree_path), &["rev-parse", "HEAD"]).trim(),
        later
    );

    // Reauthorize the test's existing coordinator with a supported read-only
    // harness. No provider is contacted: the bounded plan is supplied below.
    let c = db::TaskCoordinationRepo::get_task_coordination(&*f.db, &f.task_id)
        .await
        .unwrap()
        .unwrap();
    let actor = c.coordinator_actor.clone().unwrap();
    let agent = AgentRepo::get_by_id(&*f.db, actor.id())
        .await
        .unwrap()
        .unwrap();
    let profile = db::AgentProfileRepo::get_profile(&*f.db, &agent.profile_id)
        .await
        .unwrap()
        .unwrap();
    let profile_id = new_uuid_v4();
    let now = now_rfc3339();
    db::AgentProfileRepo::create_and_select_profile(
        &*f.db,
        db::CreateAgentProfile {
            id: profile_id.clone(),
            identity_id: agent.id.clone(),
            backend_kind: profile.backend_kind,
            executor_type: "codex".to_owned(),
            provider: profile.provider,
            model: profile.model,
            reasoning_effort: profile.reasoning_effort,
            permission_policy: profile.permission_policy,
            prompt_template: profile.prompt_template,
            capabilities_json: profile.capabilities_json,
            tool_policy_json: profile.tool_policy_json,
            config_json: profile.config_json,
            credential_ref: profile.credential_ref,
            daemon_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        db::SelectAgentProfile {
            identity_id: agent.id.clone(),
            profile_id,
            expected_version: agent.version,
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();
    let service = TaskCoordinationService::new(f.db.clone(), Arc::new(EventBus::new(64)))
        .with_workspace_root(f.workspace_root.path().to_path_buf())
        .with_work_unit_service(units.clone());
    let task = TaskRepo::get_by_id(&*f.db, &f.task_id, false)
        .await
        .unwrap()
        .unwrap();
    service
        .authorize(
            &f.task_id,
            &f.owner_id,
            services::AuthorizationInput {
                expected_task_version: task.version,
                expected_coordination_version: c.authorization_version,
                mode: db::TaskCoordinationMode::PrepareAndExecute,
                coordinator_task_role_id: c.coordinator_task_role_id.clone(),
                coordinator_actor: Some(actor.clone()),
                envelope: Some(serde_json::from_str(&c.envelope_json).unwrap()),
                idempotency_key: "authorize-conflict-recovery".to_owned(),
            },
        )
        .await
        .unwrap();
    service.process_integration_recoveries(10).await.unwrap();
    let request_id: String = sqlx::query_scalar(
        "SELECT request_id FROM work_unit_integration_recovery WHERE source_work_unit_id=?",
    )
    .bind(&original)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    let request = db::TaskCoordinationRepo::get_task_coordination_request(&*f.db, &request_id)
        .await
        .unwrap()
        .unwrap();
    let c = db::TaskCoordinationRepo::get_task_coordination(&*f.db, &f.task_id)
        .await
        .unwrap()
        .unwrap();
    let role = TaskRoleRepo::get_by_id(&*f.db, c.coordinator_task_role_id.as_deref().unwrap())
        .await
        .unwrap()
        .unwrap();
    let source_event_id:String=sqlx::query_scalar("SELECT id FROM domain_event WHERE entity_id=? AND event_type='task.coordination_requested' ORDER BY sequence LIMIT 1").bind(&request.id).fetch_one(f.db.pool()).await.unwrap();
    let event = DomainEventRepo::get_event(&*f.db, &source_event_id)
        .await
        .unwrap()
        .unwrap();
    let wake_id = new_uuid_v4();
    let plan_execution = new_uuid_v4();
    db::OrchestratorWakeRepo::admit_orchestrator_wake(
        &*f.db,
        db::CreateOrchestratorWake {
            id: wake_id.clone(),
            event_id: event.id,
            event_sequence: event.sequence,
            task_id: f.task_id.clone(),
            task_role_id: role.id.clone(),
            coordination_mode: role.coordination_mode,
            actor_kind: ActorKind::Agent,
            actor_id: actor.id().to_owned(),
            work_unit_id: None,
            correlation_id: event.correlation_id,
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 2,
            policy_digest: "808c5823a10b01365d979b93bf455b79b95fd8a3fe7802403d7de9e61fe404d5"
                .to_owned(),
            task_role_version: role.version,
            task_role_policy_json: role.policy_json,
            coordination_request_id: Some(request.id.clone()),
            available_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();
    db::OrchestratorWakeRepo::claim_orchestrator_wake(
        &*f.db,
        db::ClaimOrchestratorWake {
            lease_owner: "recovery-plan-test".to_owned(),
            now: now.clone(),
            leased_until: "2099-01-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    db::OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        &*f.db,
        db::ReserveOrchestratorWakeExecution {
            wake_id: wake_id.clone(),
            lease_owner: "recovery-plan-test".to_owned(),
            execution_id: plan_execution.clone(),
            now: now.clone(),
        },
    )
    .await
    .unwrap();
    let task = TaskRepo::get_by_id(&*f.db, &f.task_id, false)
        .await
        .unwrap()
        .unwrap();
    let output=serde_json::json!({"schema_version":1,"request_id":request.id,"task_id":f.task_id,"task_version":task.version,"authorization_version":c.authorization_version,"team_digest":c.team_digest,"envelope_digest":c.envelope_digest,"objective_digest":request.objective_digest,
        "work_units":[{"key":"reconcile","title":"Reconcile the exact integration conflict","scope":"Preserve original correction and later Task changes","role":"implementer","assigned_actor":{"kind":"agent","id":f.implementer_id},"parent_key":null,"depends_on":[],"requires_integration":true,"execution_instructions":format!("Merge {source} in this isolated workspace, reconcile conflicts and preserve its ancestry and later Task changes."),"review_subject_key":null,"acceptance":[],"artifact_inputs":[],"repository_ids":[f.repo_id]}],
        "review_policy_digest":digest('f'),"review_checkpoints":[{"key":"recovered-boundary","after_work_unit_keys":["reconcile"],"repository_ids":[f.repo_id],"reason":"Independent review of reconciled security boundary"}]
    }).to_string();
    sqlx::query("INSERT INTO execution(id,task_id,agent_id,role,status,summary,actor_kind,actor_id,created_at,updated_at) VALUES(?,?,?,?,'completed',?,'agent',?,?,?)")
        .bind(&plan_execution).bind(&f.task_id).bind(actor.id()).bind(&role.role).bind(&output).bind(actor.id()).bind(&now).bind(&now).execute(f.db.pool()).await.unwrap();
    sqlx::query("UPDATE task_coordination_request SET execution_id=?,state='running',version=version+1,updated_at=? WHERE id=?").bind(&plan_execution).bind(&now).bind(&request.id).execute(f.db.pool()).await.unwrap();
    let current = db::TaskCoordinationRepo::get_task_coordination_request(&*f.db, &request.id)
        .await
        .unwrap()
        .unwrap();
    let completed = ExecutionRepo::get_by_id(&*f.db, &plan_execution)
        .await
        .unwrap()
        .unwrap();
    service.complete_turn(&current, &completed).await.unwrap();
    service.process_integration_recoveries(10).await.unwrap();
    let recovery:String=sqlx::query_scalar("SELECT recovery_work_unit_id FROM work_unit_integration_recovery WHERE source_work_unit_id=?").bind(&original).fetch_one(f.db.pool()).await.unwrap();
    let (workspace, path, base, recovery_execution) =
        prepare_correction_execution(&f, task_service.clone(), &recovery).await;
    let merge = std::process::Command::new("git")
        .current_dir(&path)
        .args(["merge", "--no-ff", "--no-commit", &source])
        .output()
        .unwrap();
    assert_eq!(
        merge.status.code(),
        Some(1),
        "the fixture must reconcile a real content conflict"
    );
    let reconciled = complete_correction_result(
        &f,
        task_service.clone(),
        &recovery,
        &recovery_execution,
        &workspace,
        base,
        "boundary.txt",
        "later Task change\noriginal correction\n",
        "reconcile original correction with later changes",
    )
    .await;
    assert!(git::is_ancestor(Path::new(&path), &source, &reconciled)
        .await
        .unwrap());
    assert!(git::is_ancestor(Path::new(&path), &later, &reconciled)
        .await
        .unwrap());
    run_dispatcher_check(&f, task_service).await.unwrap();
    // Historical reviewer preflight failures must not poison a fresh range
    // after the Human has saved an eligible current team. Include this head
    // too: restarting recovery must reevaluate, not repeat the stale reason.
    let mut unavailable = Vec::new();
    for head in [&f.boundary_head, &later, &reconciled] {
        let id = new_uuid_v4();
        let now = now_rfc3339();
        ReviewCheckpointRepo::upsert_queued_review_checkpoint(
            &*f.db,
            UpsertQueuedReviewCheckpoint {
                checkpoint: ReviewCheckpoint {
                    id: id.clone(),
                    task_id: f.task_id.clone(),
                    repo_id: f.repo_id.clone(),
                    state: ReviewCheckpointState::Blocked,
                    reasons: vec![ReviewCheckpointReason::AfterWorkUnit],
                    attempt: 1,
                    base_commit: None,
                    head_commit: head.clone(),
                    range_id: None,
                    policy_revision: f.policy_revision,
                    blocked_code: Some("review.checkpoint.reviewer_unavailable".to_owned()),
                    blocked_detail_json: None,
                    version: 1,
                    created_at: now.clone(),
                    updated_at: now,
                },
                request: None,
                supersede: Vec::new(),
                events: Vec::new(),
            },
        )
        .await
        .unwrap();
        unavailable.push(id);
    }
    service.process_integration_recoveries(10).await.unwrap();
    let phase: String = sqlx::query_scalar(
        "SELECT state FROM work_unit_integration_recovery WHERE source_work_unit_id=?",
    )
    .bind(&original)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    assert_eq!(phase, "reviewing");
    let (_, second_integration) = normal_integration_result(
        &f,
        &f.boundary_head,
        "boundary.txt",
        "another independently completed correction\n",
        true,
    )
    .await;
    service.process_integration_recoveries(10).await.unwrap();
    let second_request:Option<String>=sqlx::query_scalar("SELECT request.state FROM work_unit_integration_recovery recovery JOIN work_unit_repository_integration source ON source.work_unit_integration_id=recovery.integration_id JOIN task_coordination_request request ON request.id=recovery.request_id WHERE source.id=?")
        .bind(&second_integration).fetch_optional(f.db.pool()).await.unwrap();
    assert_eq!(
        second_request.as_deref(),
        Some("requested"),
        "a review wait must not block planning another completed correction needed by that review"
    );
    let premature:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM work_unit_integration WHERE work_unit_id=? AND outcome='success')").bind(&original).fetch_one(f.db.pool()).await.unwrap();
    assert!(
        !premature,
        "worker completion/integration must not substitute for independent review"
    );
    let recovered_integration:String=sqlx::query_scalar("SELECT id FROM work_unit_repository_integration WHERE work_unit_id=? AND outcome IN ('success','unchanged') ORDER BY created_at DESC LIMIT 1").bind(&recovery).fetch_one(f.db.pool()).await.unwrap();
    let contributors = services::review_range::attribution::ReviewAttribution::new(
        f.db.clone(),
        f.workspace_root.path().to_path_buf(),
    )
    .contributors(&f.task_id, &f.repo_id, &f.base_commit, &reconciled)
    .await
    .unwrap();
    assert!(
        contributors
            .contributors
            .iter()
            .any(|c| c.execution_id.as_deref() == Some(execution.as_str())),
        "independent review must retain the original result Actor as a contributor"
    );
    ReviewScheduler::new(f.db.clone(), f.workspace_root.path().to_path_buf())
        .reconcile_task(&f.task_id)
        .await
        .expect("recovered integrated range schedules independently");
    for id in unavailable {
        let old = ReviewCheckpointRepo::get_review_checkpoint(&*f.db, &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old.state, ReviewCheckpointState::Superseded);
    }
    let observed: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT state,head_commit,blocked_code FROM review_checkpoint WHERE task_id=? AND repo_id=?",
    )
    .bind(&f.task_id)
    .bind(&f.repo_id)
    .fetch_all(f.db.pool())
    .await
    .unwrap();
    let review_base:Option<String>=sqlx::query_scalar("SELECT base_commit FROM review_checkpoint WHERE task_id=? AND repo_id=? AND head_commit=? AND state IN ('pending','in_review') ORDER BY created_at DESC LIMIT 1")
        .bind(&f.task_id).bind(&f.repo_id).bind(&reconciled).fetch_optional(f.db.pool()).await.unwrap();
    let review_base =
        review_base.unwrap_or_else(|| panic!("recovered head must be scheduled: {observed:?}"));
    assert_eq!(
        review_base, f.base_commit,
        "a recovered failed boundary must be reviewed from the Task base"
    );
    let retains_boundary_contributor: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM review_checkpoint checkpoint JOIN review_range_contributor contributor ON contributor.range_id=checkpoint.range_id WHERE checkpoint.task_id=? AND checkpoint.head_commit=? AND checkpoint.state IN ('pending','in_review') AND contributor.execution_id=?)",
    )
    .bind(&f.task_id)
    .bind(&reconciled)
    .bind(&f.boundary_execution_id)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    assert!(
        retains_boundary_contributor,
        "reviewer independence must cover the full frozen range, including the original boundary"
    );
    publish_range_review(
        &f,
        &f.base_commit,
        &reconciled,
        &recovered_integration,
        ReviewVerdict::Pass,
        None,
        &[(finding, ReviewResolutionOutcome::Fixed)],
    )
    .await;
    service.process_integration_recoveries(10).await.unwrap();
    let phase: String = sqlx::query_scalar(
        "SELECT state FROM work_unit_integration_recovery WHERE source_work_unit_id=?",
    )
    .bind(&original)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    assert_eq!(phase, "resolved");
    let original_conflict:String=sqlx::query_scalar("SELECT outcome FROM work_unit_integration WHERE operation_idempotency_key='original-conflict'").fetch_one(f.db.pool()).await.unwrap();
    assert_eq!(original_conflict, "conflict");
    let success:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM work_unit_integration WHERE work_unit_id=? AND outcome='success')").bind(&original).fetch_one(f.db.pool()).await.unwrap();
    assert!(success);
    assert_eq!(
        git(Path::new(&target.worktree_path), &["rev-parse", "HEAD"]).trim(),
        reconciled,
        "settlement is an unchanged integration, not another rewrite"
    );
}

async fn fail_invalid_report(
    f: &CycleFixture,
    execution_id: &str,
    failure: &str,
) -> db::DomainEvent {
    let mut failed_event = event(
        "execution.failed",
        "execution",
        execution_id,
        &f.task_id,
        &ActorRef::Agent(f.reviewer_id.clone()),
    );
    failed_event.payload_json = serde_json::json!({"task_id":f.task_id}).to_string();
    let (_, failure_event) = ExecutionRepo::update_with_event(
        &*f.db,
        db::UpdateExecution {
            id: execution_id.to_owned(),
            status: Some(ExecutionStatus::Failed),
            error: Some(Some(failure.to_owned())),
            summary: Some(Some(
                "Original invalid review output is retained".to_owned(),
            )),
            updated_at: now_rfc3339(),
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            executor_config_snapshot_json: None,
        },
        failed_event,
    )
    .await
    .unwrap();
    failure_event
}

#[tokio::test]
async fn report_repair_requires_coordinator_and_reuses_exact_read_only_subject() {
    let f = fixture_with_reviewer_executor("codex").await;
    let setup_event = DomainEventRepo::append_event(
        &*f.db,
        event(
            "task.updated",
            "task",
            &f.task_id,
            &f.task_id,
            &ActorRef::Human(f.owner_id.clone()),
        ),
    )
    .await
    .unwrap();
    let (_, old_coordinator) =
        insert_range_triage_request_inner(&f, "", "", Some(setup_event)).await;
    let (checkpoint, range_id, review_unit_id, _) = activate_or_reuse_checkpoint(
        &f,
        &f.base_commit,
        &f.boundary_head,
        &f.boundary_integration_id,
    )
    .await;
    work_unit_service(&f)
        .prepare_workspace_group(
            services::collaboration_service::CollaborationActorSource::Human(f.owner_id.clone()),
            &review_unit_id,
        )
        .await
        .unwrap();
    let service = task_service(&f);
    let first = service
        .launch_work_unit_execution(
            &review_unit_id,
            1,
            "Review the exact frozen subject".to_owned(),
            Vec::new(),
            None,
        )
        .await
        .unwrap();
    let failure="completed Review Execution result could not be materialized: coordination review.report.invalid_findings: unknown variant `A finding title`, expected P0, P1, P2 or P3";
    let failure_event = fail_invalid_report(&f, &first.execution.id, failure).await;
    let retry = services::task_failure_retry::TaskFailureRetryService::new(
        Arc::clone(&f.db),
        Arc::new(EventBus::new(32)),
    );
    retry.process_domain_event(&failure_event).await.unwrap();
    let status = retry.status(&f.task_id).await.unwrap();
    assert_eq!(status.report_repairs.len(), 1);
    assert_eq!(status.report_repairs[0].state, "queued");
    assert!(
        service
            .launch_work_unit_execution(
                &review_unit_id,
                1,
                "Must wait for the coordinator".to_owned(),
                Vec::new(),
                None
            )
            .await
            .is_err(),
        "ordinary admission cannot bypass repair authorization"
    );
    let request_id: String = sqlx::query_scalar(
        "SELECT requested_event_id FROM review_report_repair WHERE source_execution_id=?",
    )
    .bind(&first.execution.id)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    let request = DomainEventRepo::get_event(&*f.db, &request_id)
        .await
        .unwrap()
        .unwrap();
    let (_, coordinator) = insert_range_triage_request_inner(&f, "", "", Some(request)).await;
    assert!(
        services::review_report_repair::authorize(&f.db, &first.execution.id, &old_coordinator)
            .await
            .is_err(),
        "an unrelated earlier coordinator cannot authorize this source"
    );
    use sha2::Digest;
    let action_json = format!(
        r#"{{"type":"repair_review_report","source_execution_id":"{}"}}"#,
        first.execution.id
    );
    let action_digest = hex::encode(sha2::Sha256::digest(action_json.as_bytes()));
    for (index, digest) in [
        (0, action_digest.clone()),
        (1, "unrelated-source-digest".to_owned()),
    ] {
        db::OrchestratorWakeRepo::reserve_orchestrator_action(
            &*f.db,
            db::ReserveOrchestratorAction {
                execution_id: coordinator.clone(),
                action_index: index,
                action_type: "review_report_repair".to_owned(),
                action_digest: digest,
                result_id: new_uuid_v4(),
                now: now_rfc3339(),
            },
        )
        .await
        .unwrap();
    }
    services::review_report_repair::authorize(&f.db, &first.execution.id, &coordinator)
        .await
        .unwrap();
    let receipts: Vec<(i64, String)> = sqlx::query_as(
        "SELECT action_index,state FROM orchestrator_action WHERE execution_id=? ORDER BY action_index",
    ).bind(&coordinator).fetch_all(f.db.pool()).await.unwrap();
    assert_eq!(
        receipts,
        vec![(0, "completed".to_owned()), (1, "reserved".to_owned())],
        "the exact grant and action receipt commit together; unrelated digests stay reserved"
    );
    db::OrchestratorWakeRepo::reserve_orchestrator_action(
        &*f.db,
        db::ReserveOrchestratorAction {
            execution_id: coordinator.clone(),
            action_index: 2,
            action_type: "review_report_repair".to_owned(),
            action_digest,
            result_id: new_uuid_v4(),
            now: now_rfc3339(),
        },
    )
    .await
    .unwrap();
    services::review_report_repair::authorize(&f.db, &first.execution.id, &coordinator)
        .await
        .unwrap();
    let recovered: String = sqlx::query_scalar(
        "SELECT state FROM orchestrator_action WHERE execution_id=? AND action_index=2",
    )
    .bind(&coordinator)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    assert_eq!(
        recovered, "completed",
        "replay completes a receipt for an already durable exact grant"
    );
    let child = service
        .launch_work_unit_execution(
            &review_unit_id,
            1,
            "Regenerate the report".to_owned(),
            Vec::new(),
            None,
        )
        .await
        .unwrap();
    let frozen = ReviewCheckpointRepo::get_work_unit_review_range(&*f.db, &review_unit_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(frozen.range_id, range_id);
    assert_eq!(frozen.checkpoint_id, checkpoint.id);
    assert_eq!(child.execution.actor_ref(), first.execution.actor_ref());
    assert_eq!(child.execution.work_unit_id, first.execution.work_unit_id);
    assert!(
        child
            .execution
            .summary
            .as_deref()
            .unwrap_or_default()
            .contains("REPAIR YOUR INVALID REVIEW REPORT"),
        "fresh worker receives exact feedback and the frozen review contract"
    );
    let row: (String, String) = sqlx::query_as(
        "SELECT state,retry_execution_id FROM review_report_repair WHERE source_execution_id=?",
    )
    .bind(&first.execution.id)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    assert_eq!(row, ("retrying".to_owned(), child.execution.id.clone()));
    let source = ExecutionRepo::get_by_id(&*f.db, &first.execution.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(source.status, ExecutionStatus::Failed);
    assert_eq!(source.error.as_deref(), Some(failure));
    assert_eq!(
        source.summary.as_deref(),
        Some("Original invalid review output is retained")
    );
    assert!(service
        .launch_work_unit_execution(
            &review_unit_id,
            1,
            "No duplicate retry".to_owned(),
            Vec::new(),
            None
        )
        .await
        .is_err());
    let reports: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM review_range_report WHERE checkpoint_id=?")
            .bind(&checkpoint.id)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    assert_eq!(
        reports, 0,
        "repair admission never invents or passes a review report"
    );
}

/// Bind the fixture's current grant and range producers to one running batch.
async fn seed_running_batch(f: &CycleFixture, range_id: &str) {
    for statement in [
        "DROP TRIGGER project_plan_batch_coordination_authorization_scope_guard",
        "INSERT INTO project_plan_batch
             (id, project_id, graph_version, state, preparation_complete, max_parallel_tasks,
              authorized_by, idempotency_key, created_at, updated_at)
         SELECT 'batch', p.project_id, p.version, 'running', 1, 1, c.requested_by, 'key',
                p.updated_at, p.updated_at
         FROM project_plan p JOIN task t ON t.project_id=p.project_id
         JOIN task_coordination c ON c.task_id=t.id",
        "INSERT INTO project_plan_batch_task
             (batch_id, task_id, state, authorization_baseline_json,
              coordination_snapshot_json, coordination_snapshot_digest)
         SELECT 'batch', t.id, 'started', '{}',
            json_object('task_title', t.title, 'task_description', t.description,
                'task_repo_id', t.repo_id, 'task_parent_task_id', t.parent_task_id,
                'authorization_version', c.authorization_version,
                'team_generation', c.team_generation, 'team_digest', c.team_digest,
                'envelope_digest', c.envelope_digest, 'role_id', c.coordinator_task_role_id,
                'actor_kind', c.coordinator_actor_kind, 'actor_id', c.coordinator_actor_id),
            c.team_digest
         FROM task t JOIN task_coordination c ON c.task_id=t.id",
        "INSERT INTO project_plan_batch_coordination_authorization
            (batch_id, project_id, task_id, authorization_version, authorized_by,
             expected_batch_version, expected_graph_version, task_version, task_objective_digest,
             task_title, task_description, task_repo_id, task_parent_task_id, team_generation,
             team_digest, envelope_digest, unconfigured_default_refresh, mode,
             role_id, actor_kind, actor_id, created_at)
         SELECT 'batch', t.project_id, t.id, c.authorization_version, c.requested_by, 1,
                p.version, t.version, c.team_digest, t.title, t.description, t.repo_id,
                t.parent_task_id, c.team_generation, c.team_digest, c.envelope_digest, 0, c.mode,
                c.coordinator_task_role_id, c.coordinator_actor_kind, c.coordinator_actor_id,
                c.created_at
         FROM task t JOIN task_coordination c ON c.task_id=t.id
         JOIN project_plan p ON p.project_id=t.project_id",
    ] {
        sqlx::query(statement)
            .execute(f.db.pool())
            .await
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }
    sqlx::query(
        "INSERT INTO project_plan_batch_execution
         SELECT DISTINCT contributor.execution_id, 'batch', contributor.task_id,
                c.authorization_version
         FROM review_range_contributor contributor
         JOIN task_coordination c ON c.task_id=contributor.task_id
         WHERE contributor.range_id=? AND contributor.execution_id IS NOT NULL",
    )
    .bind(range_id)
    .execute(f.db.pool())
    .await
    .expect("range producers belong to the batch");
}

/// Regression: V209 emitted a generic rework event, which a batch-bound Task
/// ignored. The consumer moved on and the repair stayed queued forever.
#[tokio::test]
async fn report_repair_in_a_batch_wakes_its_coordinator_after_the_event_was_consumed() {
    let f = fixture_with_reviewer_executor("codex").await;
    let setup_event = DomainEventRepo::append_event(
        &*f.db,
        event(
            "task.updated",
            "task",
            &f.task_id,
            &f.task_id,
            &ActorRef::Human(f.owner_id.clone()),
        ),
    )
    .await
    .unwrap();
    insert_range_triage_request_inner(&f, "", "", Some(setup_event)).await;
    let (_, range_id, review_unit_id, _) = activate_or_reuse_checkpoint(
        &f,
        &f.base_commit,
        &f.boundary_head,
        &f.boundary_integration_id,
    )
    .await;
    seed_running_batch(&f, &range_id).await;
    work_unit_service(&f)
        .prepare_workspace_group(
            services::collaboration_service::CollaborationActorSource::Human(f.owner_id.clone()),
            &review_unit_id,
        )
        .await
        .unwrap();
    let first = task_service(&f)
        .launch_work_unit_execution(
            &review_unit_id,
            1,
            "Review the exact frozen subject".to_owned(),
            Vec::new(),
            None,
        )
        .await
        .expect("batch range review admits");
    let failure_event = fail_invalid_report(
        &f,
        &first.execution.id,
        "completed Review Execution result could not be materialized: coordination review.report.invalid_findings: resolutions may only name the frozen input findings",
    )
    .await;
    services::task_failure_retry::TaskFailureRetryService::new(
        Arc::clone(&f.db),
        Arc::new(EventBus::new(32)),
    )
    .process_domain_event(&failure_event)
    .await
    .unwrap();
    let request_id: String = sqlx::query_scalar(
        "SELECT requested_event_id FROM review_report_repair
         WHERE source_execution_id=? AND state='queued'",
    )
    .bind(&first.execution.id)
    .fetch_one(f.db.pool())
    .await
    .expect("repair is queued");
    // An earlier runtime already acknowledged every event without a wake.
    sqlx::query(
        "INSERT INTO event_consumer_cursor (consumer_name, last_sequence, version, updated_at)
         SELECT 'task-orchestrator-wakes', MAX(sequence), 1, ? FROM domain_event WHERE true
         ON CONFLICT(consumer_name) DO UPDATE SET
             last_sequence = excluded.last_sequence,
             version = event_consumer_cursor.version + 1,
             updated_at = excluded.updated_at",
    )
    .bind(now_rfc3339())
    .execute(f.db.pool())
    .await
    .expect("consumer cursor is past the repair request");

    let runtime = services::OrchestratorRuntime::new(
        Arc::clone(&f.db),
        Arc::new(EventBus::new(32)),
        Arc::new(task_service(&f)),
    );
    for (batch_state, expected) in [("paused", 0), ("running", 1), ("running", 1)] {
        sqlx::query("UPDATE project_plan_batch SET state=?")
            .bind(batch_state)
            .execute(f.db.pool())
            .await
            .unwrap();
        runtime.run_once(100).await.expect("runtime recovers");
        let wakes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM orchestrator_wake wake
             JOIN task_coordination c ON c.task_id=wake.task_id
              AND c.coordinator_task_role_id=wake.task_role_id
              AND c.coordinator_actor_id=wake.actor_id
             WHERE wake.event_id=?",
        )
        .bind(&request_id)
        .fetch_one(f.db.pool())
        .await
        .unwrap();
        assert_eq!(wakes, expected, "batch {batch_state}");
    }
}

#[tokio::test]
async fn report_repair_result_capture_survives_retry_exhaustion_but_not_revoked_lease() {
    let f = fixture().await;
    let (report, digest, _) = publish_range_review(
        &f,
        &f.base_commit,
        &f.boundary_head,
        &f.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("F-1", ReviewFindingSeverity::P2)),
        &[],
    )
    .await;
    let finding: String =
        sqlx::query_scalar("SELECT id FROM review_finding WHERE report_artifact_id=?")
            .bind(&report)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    let correction = complete_range_triage(&f, &report, &digest, &finding).await;
    let service = Arc::new(task_service(&f));
    AgentRepo::set_paused(&*f.db, &f.implementer_id, true)
        .await
        .unwrap();
    run_dispatch(&f, Arc::clone(&service)).await.unwrap();
    AgentRepo::set_paused(&*f.db, &f.implementer_id, false)
        .await
        .unwrap();
    let worker = service
        .launch_work_unit_execution(
            &correction,
            1,
            "Preserve this running result".to_owned(),
            Vec::new(),
            None,
        )
        .await
        .unwrap();
    let path: String = sqlx::query_scalar("SELECT worktree_path FROM workspace WHERE id=?")
        .bind(worker.execution.workspace_id.as_deref().unwrap())
        .fetch_one(f.db.pool())
        .await
        .unwrap();
    let sha = commit_file(
        Path::new(&path),
        "retained.txt",
        "retained work\n",
        "completed before another failure",
    );
    let retry = services::task_failure_retry::TaskFailureRetryService::new(
        Arc::clone(&f.db),
        Arc::new(EventBus::new(32)),
    );
    for i in 0..=32 {
        let id = new_uuid_v4();
        let now = now_rfc3339();
        let (_, event) = ExecutionRepo::create_with_event(
            &*f.db,
            CreateExecution {
                id: id.clone(),
                task_id: f.task_id.clone(),
                agent_id: None,
                actor_ref: None,
                role: "implementer".to_owned(),
                status: ExecutionStatus::Failed,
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
                error: Some(format!("unrelated failure {i}")),
                executor_config_snapshot_json: None,
                workspace_id: None,
                created_at: now.clone(),
                updated_at: now,
            },
            event(
                "execution.failed",
                "execution",
                &id,
                &f.task_id,
                &ActorRef::Human(f.owner_id.clone()),
            ),
        )
        .await
        .unwrap();
        retry.process_domain_event(&event).await.unwrap();
    }
    let results = service
        .record_execution_repository_results(&worker.execution.id)
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].after_sha.as_deref(), Some(sha.as_str()));
    assert!(service
        .launch_work_unit_execution(
            &correction,
            1,
            "New dispatch remains fenced".to_owned(),
            Vec::new(),
            None
        )
        .await
        .is_err());
    let lease = db::WorkspaceLeaseRepo::get_active_for_execution_workspace(
        &*f.db,
        &worker.execution.id,
        worker.execution.workspace_id.as_deref().unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    db::WorkspaceLeaseRepo::revoke(&*f.db, &lease.id, lease.version, &now_rfc3339())
        .await
        .unwrap();
    assert!(
        service
            .record_execution_repository_results(&worker.execution.id)
            .await
            .is_err(),
        "capture retains the exact lease fence even after recording a result"
    );
}

#[tokio::test]
async fn retirement_skips_an_unstarted_fix_without_passing_the_new_range() {
    let f = fixture().await;
    let (report, digest, _) = publish_range_review(
        &f,
        &f.base_commit,
        &f.boundary_head,
        &f.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R1", ReviewFindingSeverity::P2)),
        &[],
    )
    .await;
    let finding: String =
        sqlx::query_scalar("SELECT id FROM review_finding WHERE report_artifact_id=?")
            .bind(&report)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    let unit = complete_range_triage(&f, &report, &digest, &finding).await;
    let eligible = || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM review_correction_retirement WHERE work_unit_id=?)",
        )
        .bind(&unit)
        .fetch_one(f.db.pool())
        .await
        .unwrap()
    };
    assert!(!eligible().await);
    let (head, integration) = normal_integration_after_correction(&f, &f.boundary_head).await;
    let scheduler = ReviewScheduler::new(Arc::clone(&f.db), f.workspace_root.path().to_path_buf());
    let checkpoint = scheduler
        .request(
            services::review_range::ReviewRequestSource::Human {
                user_id: f.owner_id.clone(),
            },
            &f.task_id,
            &f.repo_id,
            "Other work addressed the same finding".into(),
            "retirement-review",
        )
        .await
        .unwrap();
    assert_eq!(
        frozen_input_finding_ids(&f, &checkpoint.id).await,
        vec![finding.clone()]
    );
    let (new_report, _, _) = publish_range_review(
        &f,
        checkpoint.base_commit.as_deref().unwrap(),
        &head,
        &integration,
        ReviewVerdict::RequestChanges,
        Some(("R2", ReviewFindingSeverity::P1)),
        &[(finding.clone(), ReviewResolutionOutcome::Fixed)],
    )
    .await;
    assert!(eligible().await);
    let service = Arc::new(task_service(&f));
    run_dispatch(&f, Arc::clone(&service)).await.unwrap();
    run_dispatch(&f, service).await.unwrap();
    assert!(!eligible().await);
    let result: (String, i64, i64) = sqlx::query_as(
        "SELECT u.status, (SELECT count(*) FROM execution WHERE work_unit_id=u.id),
         (SELECT count(*) FROM domain_event e WHERE e.entity_id=u.id
            AND e.event_type='work_unit.cancelled' AND e.actor_type='system'
            AND json_extract(e.payload_json,'$.reason')='review_findings_already_fixed'
            AND json_extract(e.payload_json,'$.head_commit')=?
            AND EXISTS (SELECT 1 FROM json_each(e.payload_json,'$.finding_reports')
                        WHERE key=? AND value=?))
         FROM work_unit u WHERE u.id=?",
    )
    .bind(&head)
    .bind(&finding)
    .bind(&new_report)
    .bind(&unit)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    assert_eq!(result, ("cancelled".to_owned(), 0, 1));
    assert_eq!(
        coverage_status_at(&f, &head).await,
        ReviewCoverageStatus::FindingsOpen
    );
    assert!(barrier_blocks_dependent(&f).await);
}

async fn record_range_route(
    fixture: &CycleFixture,
    report_id: &str,
    report_digest: &str,
    finding_id: &str,
    disposition: &str,
) {
    let (request_id, coordinator_execution_id) =
        insert_range_triage_request(fixture, report_id, report_digest).await;
    let output = serde_json::json!({
        "schema_version": 3,
        "request_id": request_id,
        "task_id": fixture.task_id,
        "authorization_version": 1,
        "range_review": {
            "review_report_artifact_id": report_id,
            "report_digest": report_digest,
            "findings": [{
                "finding_id": finding_id,
                "disposition": disposition,
                "rationale": "The boundary needs its exact correction.",
                "instructions": "Change boundary.txt and keep the original WorkUnit unchanged."
            }]
        },
        "outputs": []
    })
    .to_string();
    sqlx::query("UPDATE execution SET summary = ? WHERE id = ?")
        .bind(&output)
        .bind(&coordinator_execution_id)
        .execute(fixture.db.pool())
        .await
        .expect("coordinator output stores");
    let request =
        db::TaskCoordinationRepo::get_task_coordination_request(&*fixture.db, &request_id)
            .await
            .expect("request loads")
            .expect("request exists");
    let execution = ExecutionRepo::get_by_id(&*fixture.db, &coordinator_execution_id)
        .await
        .expect("coordinator execution loads")
        .expect("coordinator execution exists");
    TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(32)))
        .complete_turn(&request, &execution)
        .await
        .expect("schema-3 triage completes");
}

#[tokio::test]
async fn wait_context_allows_human_review_once_after_new_input_on_a_covered_head() {
    let f = fixture().await;
    let (report, digest, _) = publish_range_review(
        &f,
        &f.base_commit,
        &f.boundary_head,
        &f.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R1", ReviewFindingSeverity::P2)),
        &[],
    )
    .await;
    let finding: String =
        sqlx::query_scalar("SELECT id FROM review_finding WHERE report_artifact_id=?")
            .bind(&report)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    record_range_route(&f, &report, &digest, &finding, "wait_for_design").await;
    assert_eq!(
        coverage_status_at(&f, &f.boundary_head).await,
        ReviewCoverageStatus::Satisfied
    );
    let scheduler = ReviewScheduler::new(Arc::clone(&f.db), f.workspace_root.path().to_path_buf());
    let request = |key| {
        scheduler.request(
            services::review_range::ReviewRequestSource::Human {
                user_id: f.owner_id.clone(),
            },
            &f.task_id,
            &f.repo_id,
            "Review the supplied design".to_owned(),
            key,
        )
    };
    assert_eq!(scheduler.reconcile_task(&f.task_id).await.unwrap(), 0);
    assert!(request("unchanged").await.is_err());
    let snapshot = services::review_context::update(
        Arc::clone(&f.db),
        Arc::new(EventBus::new(32)),
        &f.task_id,
        &f.owner_id,
        api_types::UpdateReviewContextRequest {
            expected_revision: 0,
            entries: vec![api_types::ReviewContextEntry {
                title: finding.clone(),
                repo_id: Some(f.repo_id.clone()),
                media_asset_id: None,
                content: "The approved boundary includes this case.".to_owned(),
            }],
            idempotency_key: "design-input".to_owned(),
        },
    )
    .await
    .unwrap();
    assert!(barrier_blocks_dependent(&f).await);
    let checkpoint = request("design-review").await.unwrap();
    assert_eq!(checkpoint.head_commit, f.boundary_head);
    assert_eq!(checkpoint.base_commit.as_ref(), Some(&f.base_commit));
    assert_eq!(request("design-review").await.unwrap().id, checkpoint.id);
    assert!(request("already-active").await.is_err());
    assert_eq!(
        frozen_input_finding_ids(&f, &checkpoint.id).await,
        vec![finding]
    );
    let pin: i64 = sqlx::query_scalar(
        "SELECT pin.revision FROM review_work_unit_context pin
         JOIN work_unit_review_range w ON w.review_work_unit_id=pin.work_unit_id
         WHERE w.checkpoint_id=?",
    )
    .bind(&checkpoint.id)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    assert_eq!(pin, snapshot.revision);
    assert!(barrier_blocks_dependent(&f).await);
}

#[tokio::test]
async fn wait_context_evidence_search_is_independent_and_deduplicated() {
    let f = fixture().await;
    let (report, digest, _) = publish_range_review(
        &f,
        &f.base_commit,
        &f.boundary_head,
        &f.boundary_integration_id,
        ReviewVerdict::RequestChanges,
        Some(("R1", ReviewFindingSeverity::P2)),
        &[],
    )
    .await;
    let finding: String =
        sqlx::query_scalar("SELECT id FROM review_finding WHERE report_artifact_id=?")
            .bind(&report)
            .fetch_one(f.db.pool())
            .await
            .unwrap();
    record_range_route(&f, &report, &digest, &finding, "wait_for_evidence").await;
    assert_eq!(
        coverage_status_at(&f, &f.boundary_head).await,
        ReviewCoverageStatus::Satisfied
    );
    let scheduler = ReviewScheduler::new(Arc::clone(&f.db), f.workspace_root.path().to_path_buf());

    assert_eq!(scheduler.reconcile_task(&f.task_id).await.unwrap(), 1);
    assert_eq!(scheduler.reconcile_task(&f.task_id).await.unwrap(), 0);
    let search: String = sqlx::query_scalar(
        "SELECT id FROM review_checkpoint WHERE task_id=? AND repo_id=? AND state='pending'
         AND EXISTS (SELECT 1 FROM json_each(reasons_json) WHERE value='evidence_search')",
    )
    .bind(&f.task_id)
    .bind(&f.repo_id)
    .fetch_one(f.db.pool())
    .await
    .unwrap();
    assert_eq!(
        frozen_input_finding_ids(&f, &search).await,
        vec![finding.clone()]
    );
    let checkpoint = ReviewCheckpointRepo::get_review_checkpoint(&*f.db, &search)
        .await
        .unwrap()
        .unwrap();
    assert!(!f
        .db
        .evidence_search_due(
            &f.task_id,
            &f.repo_id,
            &f.boundary_head,
            checkpoint.policy_revision,
            &[finding]
        )
        .await
        .unwrap());
    assert!(barrier_blocks_dependent(&f).await);
    for table in ["review_correction_link", "human_decision_request"] {
        let count: i64 =
            sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE task_id=?"))
                .bind(&f.task_id)
                .fetch_one(f.db.pool())
                .await
                .unwrap();
        assert_eq!(count, 0);
    }
}
