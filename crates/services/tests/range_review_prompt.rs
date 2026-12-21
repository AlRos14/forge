//! Regression: an autonomous commit-range ReviewFindings turn must be prompted
//! with schema 3 and its exact persisted range context, then complete through
//! the range triage path and allocate a linked correction.
//!
//! The fixture uses the public database contracts (including V184/V185 range
//! guards) but only the rows this contract needs: one Agent contributor, one
//! independent human reviewer, and no task review base, so no Git checkout is
//! required.

use std::sync::Arc;

use db::{
    create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations, ActivateReviewCheckpoint,
    ActorKind, ActorRef, AgentRepo, AgentStatus, ArtifactKind, ArtifactStorageKind,
    CoordinationMode, CreateAgent, CreateArtifact, CreateDomainEvent, CreateProject, CreateRepo,
    CreateRoleMembership, CreateTask, CreateTaskRole, CreateWorkUnit, CreateWorkUnitExecution,
    CreateWorkspace, CreateWorkspaceGroup, ExecutionRepo, ExecutionStatus, IngestRangeReport,
    ProjectRepo, RepoRepo, ReviewAttributionKind, ReviewCheckpoint, ReviewCheckpointReason,
    ReviewCheckpointRepo, ReviewCheckpointState, ReviewCorrectionLink, ReviewFinding,
    ReviewFindingLocation, ReviewFindingSeverity, ReviewLocationAttribution, ReviewPolicyDocument,
    ReviewPolicyRepo, ReviewPolicySource, ReviewRange, ReviewRangeContributor, ReviewRangeReport,
    ReviewRangeReportRepo, ReviewRiskClass, ReviewSizeThreshold, ReviewTriggerMode, ReviewVerdict,
    RoleMembershipRepo, RoleMembershipStatus, SqliteDb, TaskCoordinationMode, TaskLifecycleState,
    TaskRepo, TaskRepositoryRole, TaskRepositorySetRepo, TaskRepositoryWrite, TaskReviewBase,
    TaskRoleRepo, UpsertQueuedReviewCheckpoint, User, UserRepo, WorkMode, WorkUnitExecutionRepo,
    WorkUnitRepo, WorkUnitRepositoryIntegrationRepo, WorkUnitStatus, WorkUnitWorkspaceRepo,
    WorkspaceRepo, WorkspaceStatus, WriteTaskReviewPolicy,
};
use events::EventBus;
use serde_json::json;
use services::{AuthorizationInput, TaskCoordinationService};
use sqlx::Row;

fn digest(character: char) -> String {
    character.to_string().repeat(64)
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
        risk_class: ReviewRiskClass::R1,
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

struct Fixture {
    db: Arc<SqliteDb>,
    task_id: String,
    repo_id: String,
    agent_id: String,
    reviewer_id: String,
    boundary_id: String,
    boundary_execution_id: String,
    head_commit: String,
    integration_id: String,
    range_id: String,
    range_digest: String,
    checkpoint_id: String,
    review_work_unit_id: String,
    report_id: String,
    report_digest: String,
    reviewer_execution_id: String,
    request_id: String,
    coordinator_execution_id: String,
    finding_id: String,
}

async fn reserve_coordinator_attempt(
    db: &SqliteDb,
    task_id: &str,
    role_id: &str,
    actor: &ActorRef,
    execution_id: &str,
) {
    use db::{
        ClaimOrchestratorWake, CreateOrchestratorWake, DomainEventRepo, OrchestratorWakeRepo,
        ReserveOrchestratorWakeExecution,
    };
    let now = now_rfc3339();
    let role = TaskRoleRepo::get_by_id(db, role_id).await.unwrap().unwrap();
    let source =
        DomainEventRepo::append_event(db, event("task.created", "task", task_id, task_id, actor))
            .await
            .unwrap();
    let wake_id = new_uuid_v4();
    let lease_owner = format!("fixture-coordination-{execution_id}");
    OrchestratorWakeRepo::admit_orchestrator_wake(
        db,
        CreateOrchestratorWake {
            id: wake_id.clone(),
            event_id: source.id,
            event_sequence: source.sequence,
            task_id: task_id.to_owned(),
            task_role_id: role.id,
            coordination_mode: role.coordination_mode,
            actor_kind: actor.kind(),
            actor_id: actor.id().to_owned(),
            work_unit_id: None,
            correlation_id: source.correlation_id,
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 1,
            policy_digest: "fixture-policy-v1".to_owned(),
            task_role_version: role.version,
            task_role_policy_json: role.policy_json,
            coordination_request_id: None,
            available_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .unwrap();
    let claimed = OrchestratorWakeRepo::claim_orchestrator_wake(
        db,
        ClaimOrchestratorWake {
            lease_owner: lease_owner.clone(),
            now: now.clone(),
            leased_until: "2099-01-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(claimed.id, wake_id);
    OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        db,
        ReserveOrchestratorWakeExecution {
            wake_id,
            lease_owner,
            execution_id: execution_id.to_owned(),
            now,
        },
    )
    .await
    .unwrap();
}

async fn finish_coordinator_attempt(db: &SqliteDb, execution_id: &str) {
    use db::{
        OrchestratorWakeRepo, OrchestratorWakeState, TransitionOrchestratorWake,
        TransitionOrchestratorWakeExecution,
    };
    let (wake, attempt) =
        OrchestratorWakeRepo::get_orchestrator_wake_by_execution(db, execution_id)
            .await
            .unwrap()
            .unwrap();
    let now = now_rfc3339();
    assert!(
        OrchestratorWakeRepo::transition_orchestrator_wake_execution(
            db,
            TransitionOrchestratorWakeExecution {
                wake_id: wake.id.clone(),
                attempt_number: attempt.attempt_number,
                execution_id: execution_id.to_owned(),
                lease_owner: wake.lease_owner.clone(),
                expected_state: Some(attempt.state),
                state: "completed".to_owned(),
                last_error: None,
                updated_at: now.clone(),
            }
        )
        .await
        .unwrap()
    );
    assert!(OrchestratorWakeRepo::transition_orchestrator_wake(
        db,
        TransitionOrchestratorWake {
            id: wake.id,
            expected_state: Some(wake.state),
            lease_owner: wake.lease_owner,
            state: OrchestratorWakeState::Completed,
            available_at: None,
            current_attempt: None,
            last_error: None,
            updated_at: now,
        }
    )
    .await
    .unwrap());
}

async fn fixture() -> Fixture {
    fixture_with_findings(false).await
}

async fn mixed_fixture() -> Fixture {
    fixture_with_findings(true).await
}

async fn fixture_with_findings(include_p2: bool) -> Fixture {
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations(&pool).await.expect("migrations run");
    let db = Arc::new(SqliteDb::new(pool));
    let now = now_rfc3339();
    let owner_id = new_uuid_v4();
    let agent_id = new_uuid_v4();
    let reviewer_id = new_uuid_v4();
    for (id, name) in [(&owner_id, "owner"), (&reviewer_id, "reviewer")] {
        UserRepo::create_user(
            &*db,
            &User {
                id: id.clone(),
                email: format!("{id}@example.invalid"),
                password_hash: "unused".to_owned(),
                display_name: Some(name.to_owned()),
                is_admin: false,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("user inserts");
    }
    let project_id = new_uuid_v4();
    ProjectRepo::create_with_owner_membership(
        &*db,
        CreateProject {
            id: project_id.clone(),
            name: "Range prompt".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: Some(owner_id.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &new_uuid_v4(),
    )
    .await
    .expect("Project inserts");
    let repo_id = new_uuid_v4();
    RepoRepo::create(
        &*db,
        CreateRepo {
            id: repo_id.clone(),
            project_id: project_id.clone(),
            name: "range-prompt-repo".to_owned(),
            remote_url: String::new(),
            local_path: None,
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("repository inserts");
    let task_id = new_uuid_v4();
    AgentRepo::create(
        &*db,
        CreateAgent {
            id: agent_id.clone(),
            name: "Range implementer".to_owned(),
            description: None,
            executor_type: "codex".to_owned(),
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
            owner_id: Some(owner_id.clone()),
            visibility: "account".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("implementer Agent inserts");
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
            title: "Range prompt regression".to_owned(),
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
    let implementer_role = new_uuid_v4();
    let reviewer_role = new_uuid_v4();
    TaskRoleRepo::create_with_configuration(
        &*db,
        CreateTaskRole {
            id: implementer_role.clone(),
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
    TaskRoleRepo::create_with_configuration(
        &*db,
        CreateTaskRole {
            id: reviewer_role.clone(),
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
    let coordinator_role = new_uuid_v4();
    TaskRoleRepo::create_with_configuration(
        &*db,
        CreateTaskRole {
            id: coordinator_role.clone(),
            task_id: task_id.clone(),
            role: "coordinator".to_owned(),
            coordination_mode: Some(CoordinationMode::Independent),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        r#"{"schema_version":1,"display_label":null,"capabilities":["orchestration"],"rework":null}"#,
    )
    .await
    .expect("coordinator role inserts");
    for (role_id, actor_kind, actor_id) in [
        (&implementer_role, ActorKind::Agent, &agent_id),
        (&reviewer_role, ActorKind::Human, &reviewer_id),
        (&coordinator_role, ActorKind::Human, &owner_id),
    ] {
        RoleMembershipRepo::add(
            &*db,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id: role_id.clone(),
                actor_kind,
                actor_id: actor_id.clone(),
                status: RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("membership inserts");
    }
    let owner = ActorRef::Human(owner_id.clone());
    let implementer = ActorRef::Agent(agent_id.clone());
    let reviewer = ActorRef::Human(reviewer_id.clone());
    let base_commit = "base-sha".to_owned();
    let head_commit = "head-sha".to_owned();
    let boundary_id = new_uuid_v4();
    WorkUnitRepo::create(
        &*db,
        CreateWorkUnit {
            id: boundary_id.clone(),
            task_id: task_id.clone(),
            parent_work_unit_id: None,
            title: "Integrated boundary".to_owned(),
            scope: "Introduce the reviewed range".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(implementer.clone()),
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
    let repository_set_revision = TaskRepositorySetRepo::get_current(&*db, &task_id)
        .await
        .expect("repository set reads")
        .expect("repository set exists")
        .revision;
    let boundary_group = WorkspaceRepo::create_group_for_work_unit(
        &*db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            work_unit_id: boundary_id.clone(),
            root_path: format!("/tmp/forge-range-prompt/{boundary_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("boundary group creates");
    let boundary_branch = format!("agent/{task_id}-{boundary_id}");
    let boundary_workspace_id = WorkUnitWorkspaceRepo::create_for_work_unit(
        &*db,
        db::CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: new_uuid_v4(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: format!("/tmp/forge-range-prompt/{boundary_id}/{repo_id}"),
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
    sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, actor_kind, actor_id, role, status,
            before_sha, workspace_id, work_unit_id, work_unit_version, created_at, updated_at
         ) VALUES (?, ?, ?, 'agent', ?, 'implementer', 'running', ?, ?, ?, 1, ?, ?)",
    )
    .bind(&boundary_execution_id)
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&base_commit)
    .bind(&boundary_workspace_id)
    .bind(&boundary_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("boundary Execution inserts through its admission guards");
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
            after_sha: Some(Some(head_commit.clone())),
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("boundary Execution completes");
    WorkUnitRepo::transition(
        &*db,
        db::TransitionWorkUnit {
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
    .expect("boundary WorkUnit completes");
    let integration_workspace = WorkspaceRepo::create(
        &*db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            repo_id: repo_id.clone(),
            worktree_path: format!("/tmp/forge-range-prompt/integration/{task_id}"),
            branch: format!("integration/{task_id}"),
            status: WorkspaceStatus::Ready,
            before_sha: Some(base_commit.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("integration workspace creates");
    let parent_integration = WorkUnitRepo::begin_integration(
        &*db,
        db::CreateWorkUnitIntegration {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            work_unit_id: boundary_id.clone(),
            execution_id: boundary_execution_id.clone(),
            source_workspace_id: boundary_workspace_id.clone(),
            source_branch: boundary_branch.clone(),
            source_sha: head_commit.clone(),
            target_workspace_id: integration_workspace.id.clone(),
            target_branch: integration_workspace.branch.clone(),
            target_before_sha: base_commit.clone(),
            operation_idempotency_key: format!("range-prompt-integration:{task_id}"),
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
    .expect("integration parent begins");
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
            source_branch: boundary_branch,
            source_sha: head_commit.clone(),
            target_workspace_id: integration_workspace.id.clone(),
            target_branch: integration_workspace.branch.clone(),
            target_before_sha: base_commit.clone(),
            started_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("repository integration begins");
    let child_integration = WorkUnitRepositoryIntegrationRepo::transition(
        &*db,
        &child_integration.id,
        child_integration.version,
        db::WorkUnitRepositoryIntegrationOutcome::Success,
        Some(&head_commit),
        None,
        Some(&now),
        &now,
    )
    .await
    .expect("repository integration succeeds");
    WorkUnitRepo::record_integration(
        &*db,
        db::RecordWorkUnitIntegration {
            id: parent_integration.record.id.clone(),
            expected_version: parent_integration.record.version,
            outcome: db::WorkUnitIntegrationOutcome::Success,
            target_after_sha: Some(head_commit.clone()),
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
    .expect("integration parent succeeds");
    let current_policy = ReviewPolicyRepo::get_current_task_review_policy(&*db, &task_id)
        .await
        .expect("current policy reads");
    let policy_revision = ReviewPolicyRepo::write_task_review_policy(
        &*db,
        WriteTaskReviewPolicy {
            task_id: task_id.clone(),
            expected_revision: current_policy.as_ref().map(|policy| policy.revision),
            policy: policy_document(),
            digest: digest('f'),
            source: ReviewPolicySource::Owner,
            created_by_user_id: owner_id.clone(),
            gate_revisions: Vec::new(),
            initial_bases: Vec::<TaskReviewBase>::new(),
            events: Vec::new(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("review policy writes")
    .revision;
    db::TaskLifecycleRepo::transition_task_dispatch(
        &*db,
        db::TransitionTaskDispatch {
            task_id: task_id.clone(),
            operation: db::TaskDispatchOperation::Launch,
            state: db::TaskDispatchState::Running,
            expected_intent_version: 1,
            requested_by_kind: "system".to_owned(),
            requested_by_id: None,
            reason: None,
            idempotency_key: format!("range-prompt-launch:{task_id}"),
            request_digest: digest('d'),
            receipt_id: new_uuid_v4(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("Task dispatch runs");
    let checkpoint = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
        &*db,
        UpsertQueuedReviewCheckpoint {
            checkpoint: ReviewCheckpoint {
                id: new_uuid_v4(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                state: ReviewCheckpointState::Queued,
                reasons: vec![ReviewCheckpointReason::AfterWorkUnit],
                attempt: 1,
                base_commit: None,
                head_commit: head_commit.clone(),
                range_id: None,
                policy_revision,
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
    let range_id = new_uuid_v4();
    let range_digest = digest('1');
    let review_work_unit_id = new_uuid_v4();
    let coverage_revision: i64 = sqlx::query_scalar(
        "SELECT revision FROM task_review_coverage_state WHERE task_id=? AND repo_id=?",
    )
    .bind(&task_id)
    .bind(&repo_id)
    .fetch_one(db.pool())
    .await
    .expect("coverage revision reads");
    let checkpoint = ReviewCheckpointRepo::activate_review_checkpoint(
        &*db,
        ActivateReviewCheckpoint {
            checkpoint_id: checkpoint.id.clone(),
            expected_version: checkpoint.version,
            expected_coverage_revision: coverage_revision,
            expected_context_revision: None,
            range: ReviewRange {
                id: range_id.clone(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                repository_set_revision,
                base_commit: base_commit.clone(),
                head_commit: head_commit.clone(),
                base_tree: "base-tree".to_owned(),
                head_tree: "head-tree".to_owned(),
                range_digest: range_digest.clone(),
                integration_workspace_id: integration_workspace.id.clone(),
                head_integration_id: child_integration.id.clone(),
                created_at: now.clone(),
            },
            contributors: vec![ReviewRangeContributor {
                id: new_uuid_v4(),
                task_id: task_id.clone(),
                range_id: range_id.clone(),
                work_unit_id: Some(boundary_id.clone()),
                execution_id: Some(boundary_execution_id.clone()),
                attribution_id: None,
                actor: implementer.clone(),
                created_at: now.clone(),
            }],
            work_unit: CreateWorkUnit {
                id: review_work_unit_id.clone(),
                task_id: task_id.clone(),
                parent_work_unit_id: None,
                title: "Review exact range".to_owned(),
                scope: "Review the frozen commit range".to_owned(),
                execution_instructions: None,
                role: "reviewer".to_owned(),
                assigned_actor: Some(reviewer.clone()),
                requires_integration: false,
                provenance: None,
                artifact_input_ids: Vec::new(),
                repository_ids: vec![repo_id.clone()],
                review_approval_gate_id: None,
                review_approval_line_id: None,
                created_by: owner.clone(),
                created_at: now.clone(),
            },
            review_range: db::WorkUnitReviewRange {
                review_work_unit_id: review_work_unit_id.clone(),
                task_id: task_id.clone(),
                checkpoint_id: checkpoint.id.clone(),
                range_id: range_id.clone(),
                repo_id: repo_id.clone(),
                input_findings: Vec::new(),
                input_findings_digest: digest('2'),
                created_at: now.clone(),
            },
            updated_at: now.clone(),
            events: Vec::new(),
        },
    )
    .await
    .expect("checkpoint activates");
    let review_group = WorkspaceRepo::create_group_for_work_unit(
        &*db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            work_unit_id: review_work_unit_id.clone(),
            root_path: format!("/tmp/forge-range-prompt/review/{review_work_unit_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("review group creates");
    WorkUnitWorkspaceRepo::create_for_work_unit(
        &*db,
        db::CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: new_uuid_v4(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: format!(
                    "/tmp/forge-range-prompt/review/{review_work_unit_id}/{repo_id}"
                ),
                branch: format!("review/{review_work_unit_id}"),
                status: WorkspaceStatus::Ready,
                before_sha: Some(head_commit.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: review_work_unit_id.clone(),
            workspace_group_id: review_group.id,
        },
    )
    .await
    .expect("review workspace creates");
    let reviewer_execution_id = new_uuid_v4();
    WorkUnitExecutionRepo::create_for_work_unit(
        &*db,
        CreateWorkUnitExecution {
            execution: db::CreateExecution {
                id: reviewer_execution_id.clone(),
                task_id: task_id.clone(),
                agent_id: None,
                actor_ref: Some(reviewer.clone()),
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
                executor_config_snapshot_json: None,
                workspace_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: review_work_unit_id.clone(),
            work_unit_version: 1,
            workspace_leases: Vec::new(),
        },
        event(
            "execution.started",
            "execution",
            &reviewer_execution_id,
            &task_id,
            &reviewer,
        ),
    )
    .await
    .expect("reviewer Execution admits");
    let checkpoint = ReviewCheckpointRepo::get_review_checkpoint(&*db, &checkpoint.id)
        .await
        .expect("checkpoint reloads")
        .expect("checkpoint exists");
    let report_id = new_uuid_v4();
    let report_digest = digest('3');
    let finding_id = new_uuid_v4();
    let p2_finding_id = new_uuid_v4();
    let content = json!({
        "schema_version": 2,
        "kind": "review_report",
        "verdict": "request_changes",
        "summary": "The range needs one bounded correction",
        "criteria": [],
        "questions": [],
        "evidence_considered": [],
        "findings": [],
        "resolutions": [],
        "subject": {
            "task_id": task_id,
            "review_execution_id": reviewer_execution_id,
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
        &*db,
        CreateArtifact {
            id: report_id.clone(),
            task_id: task_id.clone(),
            kind: ArtifactKind::ReviewReport,
            storage_kind: ArtifactStorageKind::Inline,
            content: Some(content),
            content_ref: None,
            metadata_json: "{}".to_owned(),
            digest: Some(report_digest.clone()),
            producer_execution_id: reviewer_execution_id.clone(),
            created_at: now.clone(),
        },
        Vec::new(),
        Vec::new(),
        event(
            "artifact.created",
            "artifact",
            &report_id,
            &task_id,
            &reviewer,
        ),
        IngestRangeReport {
            report: ReviewRangeReport {
                report_artifact_id: report_id.clone(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                range_id: range_id.clone(),
                checkpoint_id: checkpoint.id.clone(),
                review_work_unit_id: review_work_unit_id.clone(),
                execution_id: reviewer_execution_id.clone(),
                actor: reviewer.clone(),
                verdict: ReviewVerdict::RequestChanges,
                report_digest: report_digest.clone(),
                created_at: now.clone(),
            },
            findings: {
                let mut findings = vec![(
                    ReviewFinding {
                        id: finding_id.clone(),
                        task_id: task_id.clone(),
                        repo_id: repo_id.clone(),
                        range_id: range_id.clone(),
                        report_artifact_id: report_id.clone(),
                        ordinal: 0,
                        label: "F-1".to_owned(),
                        severity: ReviewFindingSeverity::P1,
                        title: "Range defect".to_owned(),
                        evidence: "The exact range contains a defect".to_owned(),
                        invariant: None,
                        anchor_commit: head_commit.clone(),
                        digest: digest('4'),
                        created_at: now.clone(),
                    },
                    vec![ReviewFindingLocation {
                        finding_id: finding_id.clone(),
                        task_id: task_id.clone(),
                        ordinal: 0,
                        path: "src/lib.rs".to_owned(),
                        line_start: Some(1),
                        line_end: Some(1),
                        attribution: ReviewLocationAttribution {
                            kind: ReviewAttributionKind::WorkUnit,
                            work_unit_id: Some(boundary_id.clone()),
                            execution_id: Some(boundary_execution_id.clone()),
                            actor: Some(implementer.clone()),
                            commit_sha: Some(head_commit.clone()),
                            integration_id: Some(child_integration.id.clone()),
                            line_count: 1,
                        },
                    }],
                )];
                if include_p2 {
                    findings.push((
                        ReviewFinding {
                            id: p2_finding_id.clone(),
                            task_id: task_id.clone(),
                            repo_id: repo_id.clone(),
                            range_id: range_id.clone(),
                            report_artifact_id: report_id.clone(),
                            ordinal: 1,
                            label: "F-2".to_owned(),
                            severity: ReviewFindingSeverity::P2,
                            title: "Range nit".to_owned(),
                            evidence: "A non-blocking range nit is present".to_owned(),
                            invariant: None,
                            anchor_commit: head_commit.clone(),
                            digest: digest('b'),
                            created_at: now.clone(),
                        },
                        vec![ReviewFindingLocation {
                            finding_id: p2_finding_id.clone(),
                            task_id: task_id.clone(),
                            ordinal: 0,
                            path: "src/lib.rs".to_owned(),
                            line_start: Some(2),
                            line_end: Some(2),
                            attribution: ReviewLocationAttribution {
                                kind: ReviewAttributionKind::WorkUnit,
                                work_unit_id: Some(boundary_id.clone()),
                                execution_id: Some(boundary_execution_id.clone()),
                                actor: Some(implementer.clone()),
                                commit_sha: Some(head_commit.clone()),
                                integration_id: Some(child_integration.id.clone()),
                                line_count: 1,
                            },
                        }],
                    ));
                }
                findings
            },
            resolutions: Vec::new(),
            expected_checkpoint_version: checkpoint.version,
            next_checkpoint_state: ReviewCheckpointState::Reviewed,
            blocked_code: None,
            events: Vec::new(),
        },
    )
    .await
    .expect("range report ingests");
    ExecutionRepo::update(
        &*db,
        db::UpdateExecution {
            id: reviewer_execution_id.clone(),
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
            updated_at: now.clone(),
        },
    )
    .await
    .expect("reviewer Execution completes");
    let coordinator_execution_id = new_uuid_v4();
    reserve_coordinator_attempt(
        &db,
        &task_id,
        &coordinator_role,
        &owner,
        &coordinator_execution_id,
    )
    .await;
    ExecutionRepo::create(
        &*db,
        db::CreateExecution {
            id: coordinator_execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: None,
            actor_ref: Some(owner.clone()),
            role: "coordinator".to_owned(),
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
            executor_config_snapshot_json: None,
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("coordinator Execution inserts");
    let envelope = json!({
        "schema_version": 1,
        "max_work_units": 16,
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
    })
    .to_string();
    sqlx::query(
        "UPDATE task_coordination
         SET mode='prepare_and_execute', coordinator_task_role_id=?,
             coordinator_actor_kind='human', coordinator_actor_id=?,
             team_snapshot_json='{\"schema_version\":1,\"task_roles\":[],\"memberships\":[]}',
             team_digest=?, envelope_json=?, envelope_digest=?,
             requested_by=?, team_stale=0, updated_at=?
         WHERE task_id=?",
    )
    .bind(&coordinator_role)
    .bind(&owner_id)
    .bind(digest('5'))
    .bind(&envelope)
    .bind(digest('6'))
    .bind(&owner_id)
    .bind(&now)
    .bind(&task_id)
    .execute(db.pool())
    .await
    .expect("coordination configures");
    let request_id = new_uuid_v4();
    let task_version: i64 = sqlx::query_scalar("SELECT version FROM task WHERE id=?")
        .bind(&task_id)
        .fetch_one(db.pool())
        .await
        .expect("Task version reads");
    let brief_json = serde_json::to_string(&api_types::TaskCoordinationBriefResponse {
        objective: "Review the exact integrated range".to_owned(),
        constraints: None,
        acceptance_criteria: Vec::new(),
        context: Some(
            json!({
                "authorization_version": 1, "task_version": task_version,
                "team_digest": digest('5'), "envelope_digest": digest('6'),
                "review_report_artifact_id": report_id, "review_report_digest": report_digest,
            })
            .to_string(),
        ),
    })
    .unwrap();
    sqlx::query(
        "INSERT INTO task_coordination_request (
            id, task_id, authorization_version, mode, brief_json, objective_digest,
            request_digest, idempotency_key, state, version, created_at, updated_at,
            kind, review_report_artifact_id, review_report_digest,
            review_producer_execution_id
         ) VALUES (?, ?, 1, 'prepare_and_execute', ?, ?, ?, ?,
                   'requested', 1, ?, ?, 'review_findings', ?, ?, ?)",
    )
    .bind(&request_id)
    .bind(&task_id)
    .bind(&brief_json)
    .bind(digest('7'))
    .bind(digest('8'))
    .bind(format!("range-prompt-request:{request_id}"))
    .bind(&now)
    .bind(&now)
    .bind(&report_id)
    .bind(&report_digest)
    .bind(&reviewer_execution_id)
    .execute(db.pool())
    .await
    .expect("ReviewFindings request inserts");
    sqlx::query(
        "UPDATE task_coordination_request
         SET state='running', execution_id=?, version=version+1, updated_at=?
         WHERE id=?",
    )
    .bind(&coordinator_execution_id)
    .bind(&now)
    .bind(&request_id)
    .execute(db.pool())
    .await
    .expect("ReviewFindings request starts");
    Fixture {
        db,
        task_id,
        repo_id,
        agent_id,
        reviewer_id,
        boundary_id,
        boundary_execution_id,
        head_commit,
        integration_id: child_integration.id,
        range_id,
        range_digest,
        checkpoint_id: checkpoint.id,
        review_work_unit_id,
        report_id,
        report_digest,
        reviewer_execution_id,
        request_id,
        coordinator_execution_id,
        finding_id,
    }
}

async fn request(fixture: &Fixture) -> db::TaskCoordinationRequest {
    db::TaskCoordinationRepo::get_task_coordination_request(&*fixture.db, &fixture.request_id)
        .await
        .expect("request reads")
        .expect("request exists")
}

fn wrapped_range_context(fixture: &Fixture) -> serde_json::Value {
    json!({
        "task": {
            "id": fixture.task_id,
            "project_id": "project",
            "title": "Range prompt regression",
            "description": null,
            "lifecycle_state": "ready",
            "version": 1
        },
        "coordination_authorization_version": 1,
        "task_role": {
            "id": "implementer",
            "role": "implementer",
            "pr6_policy": {"allowed_actions": ["request_range_review"]}
        },
        "active_memberships": [],
        "wake": {"payload": {}},
        "review_findings": {
            "kind": "commit_range",
            "report_artifact_id": fixture.report_id,
            "report_digest": fixture.report_digest,
            "report": {"kind": "review_report", "verdict": "request_changes"},
            "review_work_unit_id": fixture.review_work_unit_id,
            "review_producer_execution_id": fixture.reviewer_execution_id,
            "range": {
                "id": fixture.range_id,
                "repo_id": fixture.repo_id,
                "base_commit": "base-sha",
                "head_commit": fixture.head_commit,
                "base_tree": "base-tree",
                "head_tree": "head-tree",
                "range_digest": fixture.range_digest
            },
            "checkpoint_id": fixture.checkpoint_id,
            "findings": [{
                "finding_id": fixture.finding_id,
                "ordinal": 0,
                "severity": "P1",
                "title": "Range defect",
                "evidence": "The exact range contains a defect",
                "invariant": null,
                "locations": [{
                    "path": "src/lib.rs",
                    "line_start": 1,
                    "line_end": 1,
                    "attribution": {
                        "kind": "work_unit",
                        "work_unit_id": fixture.boundary_id,
                        "execution_id": fixture.boundary_execution_id,
                        "actor": {"kind": "agent", "id": fixture.agent_id},
                        "commit_sha": fixture.head_commit,
                        "integration_id": fixture.integration_id,
                        "line_count": 1
                    }
                }]
            }],
            "coverage_by_repo": []
        }
    })
}

#[tokio::test]
async fn range_review_prompt_uses_persisted_subject_and_schema3_reaches_correction() {
    let fixture = fixture().await;
    let request = request(&fixture).await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(32)));
    let context = wrapped_range_context(&fixture);
    let prompt = service
        .render_turn_prompt(&request, &context)
        .await
        .expect("range prompt renders");
    assert!(prompt.contains("\"schema_version\":3"), "{prompt}");
    assert!(prompt.contains("\"range_review\""), "{prompt}");
    assert!(prompt.contains("\"kind\":\"commit_range\""), "{prompt}");
    assert!(prompt.contains("base-sha"), "{prompt}");
    assert!(prompt.contains("wait_for_evidence"), "{prompt}");
    assert!(prompt.contains("Omit unchanged waits"));
    assert!(prompt.contains("Severity alone never requires a Human"));
    assert!(prompt.contains("Never replay an uncertain write"));
    assert!(prompt.contains("wait_for_design"), "{prompt}");
    assert!(prompt.contains(&fixture.head_commit), "{prompt}");
    assert!(!prompt.contains("\"schema_version\":2"), "{prompt}");
    let mut malformed = context.clone();
    malformed["review_findings"]["kind"] = json!("review_report");
    assert!(
        service
            .render_turn_prompt(&request, &malformed)
            .await
            .is_err(),
        "a persisted range report must never silently fall back to schema 2"
    );

    let output = json!({
        "schema_version": 3,
        "request_id": request.id,
        "task_id": request.task_id,
        "authorization_version": request.authorization_version,
        "range_review": {
            "review_report_artifact_id": fixture.report_id,
            "report_digest": fixture.report_digest,
            "findings": [{
                "finding_id": fixture.finding_id,
                "disposition": "correct",
                "rationale": "The range contains the reported defect",
                "instructions": "Fix the attributed line and keep the range scope"
            }]
        },
        "outputs": []
    })
    .to_string();
    let now = now_rfc3339();
    ExecutionRepo::update(
        &*fixture.db,
        db::UpdateExecution {
            id: fixture.coordinator_execution_id.clone(),
            status: Some(ExecutionStatus::Completed),
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some(Some(output)),
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now,
        },
    )
    .await
    .expect("coordinator Execution completes");
    let execution = ExecutionRepo::get_by_id(&*fixture.db, &fixture.coordinator_execution_id)
        .await
        .expect("coordinator Execution reads")
        .expect("coordinator Execution exists");
    service
        .complete_turn(&request, &execution)
        .await
        .expect("schema 3 range triage completes");

    let triage: (String, String) = sqlx::query_as(
        "SELECT disposition,instructions FROM review_finding_triage
         WHERE finding_id=? AND request_id=?",
    )
    .bind(&fixture.finding_id)
    .bind(&fixture.request_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("finding triage persists");
    assert_eq!(triage.0, "correct");
    assert!(triage.1.contains("Fix the attributed line"));
    let round: i64 =
        sqlx::query_scalar("SELECT round FROM review_rework_round WHERE report_artifact_id=?")
            .bind(&fixture.report_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("rework round persists");
    assert_eq!(round, 1);
    let correction: ReviewCorrectionLink =
        sqlx::query("SELECT * FROM review_correction_link WHERE finding_id=?")
            .bind(&fixture.finding_id)
            .fetch_one(fixture.db.pool())
            .await
            .map(|row| ReviewCorrectionLink {
                correction_work_unit_id: row.try_get("correction_work_unit_id").unwrap(),
                finding_id: row.try_get("finding_id").unwrap(),
                task_id: row.try_get("task_id").unwrap(),
                repo_id: row.try_get("repo_id").unwrap(),
                report_artifact_id: row.try_get("report_artifact_id").unwrap(),
                base_commit: row.try_get("base_commit").unwrap(),
                created_at: row.try_get("created_at").unwrap(),
            })
            .expect("correction link persists");
    assert_eq!(correction.base_commit, fixture.head_commit);
    let work_unit: (String, Option<String>, Option<String>, i64) = sqlx::query_as(
        "SELECT role,assigned_actor_kind,assigned_actor_id,requires_integration
         FROM work_unit WHERE id=?",
    )
    .bind(&correction.correction_work_unit_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("correction WorkUnit exists");
    assert_eq!(work_unit.0, "implementer");
    assert_eq!(work_unit.1.as_deref(), Some("agent"));
    assert_eq!(work_unit.2.as_deref(), Some(fixture.agent_id.as_str()));
    assert_eq!(work_unit.3, 1);
    let scoped_repo: String =
        sqlx::query_scalar("SELECT repo_id FROM work_unit_repository WHERE work_unit_id=?")
            .bind(&correction.correction_work_unit_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("correction repository scope exists");
    assert_eq!(scoped_repo, fixture.repo_id);
    let request_state: String =
        sqlx::query_scalar("SELECT state FROM task_coordination_request WHERE id=?")
            .bind(&fixture.request_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("request state reads");
    assert_eq!(request_state, "triaged");

    let mut legacy = request.clone();
    legacy.id = new_uuid_v4();
    legacy.review_report_artifact_id = Some("legacy-result-report".to_owned());
    legacy.review_report_digest = Some(digest('9'));
    legacy.review_producer_execution_id = Some("legacy-result-execution".to_owned());
    let legacy_context = json!({
        "task": {"id": fixture.task_id},
        "task_role": {"pr6_policy": {"allowed_actions": []}},
        "review_findings": {
            "report_artifact_id": "legacy-result-report",
            "report_digest": digest('9'),
            "reviewed_result": {"execution_id": "legacy-result-execution"}
        }
    });
    let legacy_prompt = service
        .render_turn_prompt(&legacy, &legacy_context)
        .await
        .expect("legacy result prompt renders");
    assert!(
        legacy_prompt.contains("\"schema_version\":2"),
        "{legacy_prompt}"
    );
    assert!(
        !legacy_prompt.contains("\"range_review\""),
        "{legacy_prompt}"
    );
    let _ = (
        &fixture.agent_id,
        &fixture.reviewer_id,
        &fixture.review_work_unit_id,
        &fixture.reviewer_execution_id,
        &fixture.checkpoint_id,
    );
}

async fn prepare_retry_fixture() -> (Fixture, TaskCoordinationService, String) {
    let fixture = fixture().await;
    let owner_id: String = sqlx::query_scalar(
        "SELECT owner_id FROM project
         WHERE id=(SELECT project_id FROM task WHERE id=?)",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("Project owner reads");

    let orchestrator_role_id = new_uuid_v4();
    let now = now_rfc3339();
    TaskRoleRepo::create_with_configuration(
        &*fixture.db,
        CreateTaskRole {
            id: orchestrator_role_id.clone(),
            task_id: fixture.task_id.clone(),
            role: "orchestrator".to_owned(),
            coordination_mode: Some(CoordinationMode::Independent),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        r#"{"schema_version":1,"display_label":null,"capabilities":["orchestration"],"rework":null}"#,
    )
    .await
    .expect("orchestrator TaskRole inserts");
    RoleMembershipRepo::add(
        &*fixture.db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: orchestrator_role_id.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: fixture.agent_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("orchestrator membership inserts");

    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(32)));
    service
        .authorize(
            &fixture.task_id,
            &owner_id,
            AuthorizationInput {
                expected_task_version: 1,
                expected_coordination_version: 1,
                mode: TaskCoordinationMode::PrepareAndExecute,
                coordinator_task_role_id: Some(orchestrator_role_id),
                coordinator_actor: Some(ActorRef::Agent(fixture.agent_id.clone())),
                envelope: Some(json!({
                    "schema_version": 1,
                    "max_work_units": 16,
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
                })),
                idempotency_key: format!("retry-authorize:{}", fixture.task_id),
            },
        )
        .await
        .expect("Task coordination authorizes");

    let (failed, created) = service
        .request_review_findings_for_report(&fixture.task_id, &fixture.report_id)
        .await
        .expect("ReviewFindings request creation succeeds")
        .expect("current range report admits a request");
    assert!(created);

    let schema2 = json!({
        "schema_version": 2,
        "request_id": failed.id,
        "task_id": fixture.task_id,
        "authorization_version": failed.authorization_version,
        "review_findings": [{
            "authorization_version": failed.authorization_version,
            "review_report_artifact_id": fixture.report_id,
            "report_digest": fixture.report_digest,
            "disposition": "correct",
            "rationale": "Known prompt mismatch evidence",
            "instructions": "This response must never become schema 3",
            "micro_fix": null
        }],
        "outputs": []
    })
    .to_string();
    let failed_at = now_rfc3339();
    sqlx::query(
        "UPDATE execution SET status='completed', summary=?, updated_at=?
         WHERE id=?",
    )
    .bind(&schema2)
    .bind(&failed_at)
    .bind(&fixture.coordinator_execution_id)
    .execute(fixture.db.pool())
    .await
    .expect("failed Execution completes");
    sqlx::query(
        "UPDATE task_coordination_request
         SET state='failed', execution_id=?, failure_code='coordination.plan_invalid',
             failure_message=?, completed_at=?, updated_at=?, version=version+1
         WHERE id=? AND state='requested'",
    )
    .bind(&fixture.coordinator_execution_id)
    .bind("coordination coordination.invalid_plan: range ReviewFindings requires its schema 3 typed JSON envelope")
    .bind(&failed_at)
    .bind(&failed_at)
    .bind(&failed.id)
    .execute(fixture.db.pool())
    .await
    .expect("known failed request persists");

    (fixture, service, failed.id)
}

async fn set_dispatch_paused(fixture: &Fixture, paused: bool, owner_id: &str) {
    let version: i64 = sqlx::query_scalar("SELECT version FROM task_dispatch WHERE task_id=?")
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("dispatch version reads");
    let next = version + 1;
    let now = now_rfc3339();
    let (operation, state) = if paused {
        ("pause", "paused")
    } else {
        ("resume", "running")
    };
    sqlx::query(
        "INSERT INTO task_dispatch_receipt
            (id,task_id,operation,idempotency_key,request_digest,intent_version,created_at)
         VALUES (?,?,?,?,?,?,?)",
    )
    .bind(new_uuid_v4())
    .bind(&fixture.task_id)
    .bind(operation)
    .bind(format!("retry-{operation}:{}:{next}", fixture.task_id))
    .bind(digest('a'))
    .bind(next)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("dispatch receipt inserts");
    sqlx::query(
        "UPDATE task_dispatch SET state=?,version=?,requested_by_kind='human',
             requested_by_id=?,reason=?,updated_at=?
         WHERE task_id=? AND version=?",
    )
    .bind(state)
    .bind(next)
    .bind(owner_id)
    .bind(if paused {
        Some("retry test pause")
    } else {
        None
    })
    .bind(&now)
    .bind(&fixture.task_id)
    .bind(version)
    .execute(fixture.db.pool())
    .await
    .expect("dispatch state updates");
}

#[tokio::test]
async fn range_review_retry_is_bounded_replay_safe_and_preserves_failure() {
    let (fixture, service, failed_id) = prepare_retry_fixture().await;
    let before: (
        String,
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT state,version,execution_id,failure_code,failure_message,
                    request_digest,idempotency_key
             FROM task_coordination_request WHERE id=?",
    )
    .bind(&failed_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("failed request reads");
    let summary_before: String = sqlx::query_scalar("SELECT summary FROM execution WHERE id=?")
        .bind(&fixture.coordinator_execution_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("failed summary reads");
    let turns_before: i64 =
        sqlx::query_scalar("SELECT turn_count FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("turn count reads");

    assert_eq!(
        service
            .process_pending_review_findings_requests(10)
            .await
            .expect("retry scanner succeeds"),
        1
    );
    let (retry_id, retry_failed_id, retry_task_id, retry_auth, retry_report_id) =
        sqlx::query_as::<_, (String, String, String, i64, String)>(
            "SELECT retry_request_id,failed_request_id,task_id,authorization_version,
                    review_report_artifact_id
             FROM task_coordination_request_retry",
        )
        .fetch_one(fixture.db.pool())
        .await
        .expect("retry ledger reads");
    assert_eq!(retry_failed_id, failed_id);
    assert_eq!(retry_task_id, fixture.task_id);
    assert_eq!(retry_auth, 2);
    assert_eq!(retry_report_id, fixture.report_id);
    let retry: (
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
    ) = sqlx::query_as(
        "SELECT state,kind,review_report_artifact_id,review_report_digest,
                    review_producer_execution_id,idempotency_key
             FROM task_coordination_request WHERE id=?",
    )
    .bind(&retry_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("retry request reads");
    assert_eq!(retry.0, "requested");
    assert_eq!(retry.1, "review_findings");
    assert_eq!(retry.2.as_deref(), Some(fixture.report_id.as_str()));
    assert_eq!(retry.3.as_deref(), Some(fixture.report_digest.as_str()));
    assert_eq!(
        retry.4.as_deref(),
        Some(fixture.reviewer_execution_id.as_str())
    );
    assert_eq!(retry.5, format!("review-findings-retry:{failed_id}"));

    let after: (
        String,
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT state,version,execution_id,failure_code,failure_message,
                    request_digest,idempotency_key
             FROM task_coordination_request WHERE id=?",
    )
    .bind(&failed_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("failed request rereads");
    assert_eq!(before, after);
    let summary_after: String = sqlx::query_scalar("SELECT summary FROM execution WHERE id=?")
        .bind(&fixture.coordinator_execution_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("failed summary rereads");
    assert_eq!(summary_before, summary_after);
    assert!(summary_after.contains("\"schema_version\":2"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT turn_count FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("turn count rereads"),
        turns_before + 1
    );

    assert_eq!(
        service
            .process_pending_review_findings_requests(10)
            .await
            .expect("retry replay succeeds"),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT turn_count FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("turn count stays"),
        turns_before + 1
    );

    // A failed retry is terminal history too; the one-repair ledger prevents a
    // chain or an automatic loop.
    let failed_at = now_rfc3339();
    sqlx::query(
        "UPDATE task_coordination_request
         SET state='failed',failure_code='coordination.plan_invalid',
             failure_message=?,completed_at=?,updated_at=?,version=version+1
         WHERE id=?",
    )
    .bind("coordination coordination.invalid_plan: range ReviewFindings requires its schema 3 typed JSON envelope")
    .bind(&failed_at)
    .bind(&failed_at)
    .bind(&retry_id)
    .execute(fixture.db.pool())
    .await
    .expect("retry request fails");
    assert_eq!(
        service
            .process_pending_review_findings_requests(10)
            .await
            .expect("failed retry scanner succeeds"),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM task_coordination_request_retry")
            .fetch_one(fixture.db.pool())
            .await
            .expect("ledger count reads"),
        1
    );
}

#[tokio::test]
async fn range_review_retry_rejects_paused_revoked_stale_source_and_budget() {
    let (fixture, service, failed_id) = prepare_retry_fixture().await;
    let owner_id: String = sqlx::query_scalar(
        "SELECT owner_id FROM project
         WHERE id=(SELECT project_id FROM task WHERE id=?)",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("Project owner reads");
    let turns: i64 = sqlx::query_scalar("SELECT turn_count FROM task_coordination WHERE task_id=?")
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("turn count reads");

    let assert_skipped = || async {
        assert_eq!(
            service
                .process_pending_review_findings_requests(10)
                .await
                .expect("retry scanner succeeds"),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM task_coordination_request_retry WHERE failed_request_id=?",
            )
            .bind(&failed_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("ledger count reads"),
            0
        );
    };

    set_dispatch_paused(&fixture, true, &owner_id).await;
    assert_skipped().await;
    set_dispatch_paused(&fixture, false, &owner_id).await;

    let now = now_rfc3339();
    sqlx::query("UPDATE task_coordination SET revoked_at=?,updated_at=? WHERE task_id=?")
        .bind(&now)
        .bind(&now)
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("coordination revokes");
    assert_skipped().await;
    sqlx::query("UPDATE task_coordination SET revoked_at=NULL,updated_at=? WHERE task_id=?")
        .bind(&now)
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("coordination restores");
    sqlx::query("UPDATE task_coordination SET team_stale=1,updated_at=? WHERE task_id=?")
        .bind(&now)
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("team stales");
    assert_skipped().await;
    sqlx::query("UPDATE task_coordination SET team_stale=0,updated_at=? WHERE task_id=?")
        .bind(&now)
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("team restores");
    sqlx::query("UPDATE task_coordination SET turn_count=max_turns,updated_at=? WHERE task_id=?")
        .bind(&now)
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("budget exhausts");
    assert_skipped().await;
    sqlx::query("UPDATE task_coordination SET turn_count=?,updated_at=? WHERE task_id=?")
        .bind(turns)
        .bind(&now)
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .expect("budget restores");

    let (base_commit, head_commit, range_id, policy_revision): (String, String, String, i64) =
        sqlx::query_as(
            "SELECT base_commit,head_commit,range_id,policy_revision
             FROM review_checkpoint WHERE id=?",
        )
        .bind(&fixture.checkpoint_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("current checkpoint reads");
    let newer_checkpoint_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO review_checkpoint
            (id,task_id,repo_id,state,reasons_json,attempt,base_commit,head_commit,
             range_id,policy_revision,blocked_code,blocked_detail_json,version,
             created_at,updated_at)
         VALUES (?,?,?,'queued','[\"after_work_unit\"]',2,NULL,?,NULL,?,NULL,NULL,1,?,?)",
    )
    .bind(&newer_checkpoint_id)
    .bind(&fixture.task_id)
    .bind(&fixture.repo_id)
    .bind(&head_commit)
    .bind(policy_revision)
    .bind(&now)
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("newer queued checkpoint inserts");
    sqlx::query(
        "UPDATE review_checkpoint
         SET state='pending',base_commit=?,range_id=?,version=version+1,updated_at=?
         WHERE id=? AND version=1",
    )
    .bind(&base_commit)
    .bind(&range_id)
    .bind(&now)
    .bind(&newer_checkpoint_id)
    .execute(fixture.db.pool())
    .await
    .expect("newer checkpoint becomes pending");
    sqlx::query(
        "UPDATE review_checkpoint
         SET state='reviewed',version=version+1,updated_at=?
         WHERE id=? AND version=2",
    )
    .bind(&now)
    .bind(&newer_checkpoint_id)
    .execute(fixture.db.pool())
    .await
    .expect("newer checkpoint becomes reviewed");
    assert_skipped().await;

    sqlx::query(
        "INSERT INTO review_rework_round
            (report_artifact_id,task_id,round,request_id,created_by_kind,created_by_id,
             idempotency_key,created_at)
         VALUES (?,?,1,NULL,'agent',?,?,?)",
    )
    .bind(&fixture.report_id)
    .bind(&fixture.task_id)
    .bind(&fixture.agent_id)
    .bind(format!("retry-source-pass:{}", fixture.task_id))
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("source correction round inserts");
    assert_skipped().await;
}

#[tokio::test]
async fn range_review_retry_race_charges_one_turn_and_writes_one_ledger() {
    let (fixture, service, failed_id) = prepare_retry_fixture().await;
    let turns_before: i64 =
        sqlx::query_scalar("SELECT turn_count FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("turn count reads");
    let left_service = service.clone();
    let right_service = service.clone();
    let (left, right) = tokio::join!(
        left_service.process_pending_review_findings_requests(10),
        right_service.process_pending_review_findings_requests(10),
    );
    let total = left.expect("left retry scan") + right.expect("right retry scan");
    assert_eq!(total, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM task_coordination_request_retry WHERE failed_request_id=?"
        )
        .bind(&failed_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("ledger count reads"),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM task_coordination_request WHERE idempotency_key=?"
        )
        .bind(format!("review-findings-retry:{failed_id}"))
        .fetch_one(fixture.db.pool())
        .await
        .expect("retry request count reads"),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT turn_count FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("turn count rereads"),
        turns_before + 1
    );
}

#[tokio::test]
async fn answered_range_decision_routes_and_recovers_exact_resume_without_new_turn() {
    use db::{DomainEventRepo, HumanDecisionRepo, TaskCoordinationRepo};
    use services::human_decision_service::{AnswerDecisionInput, HumanDecisionService};
    let fixture = fixture().await;
    let bus = Arc::new(EventBus::new(32));
    let service = TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::clone(&bus));
    let original_request = request(&fixture).await;
    let output = json!({
        "schema_version":3,"request_id":original_request.id,
        "task_id":fixture.task_id,"authorization_version":original_request.authorization_version,
        "range_review":{"review_report_artifact_id":fixture.report_id,
            "report_digest":fixture.report_digest,"findings":[{
                "finding_id":fixture.finding_id,"disposition":"human",
                "rationale":"Provider evidence requires an explicit Human decision",
                "instructions":"Keep the finding open without inventing evidence"
            }]},"outputs":[]
    })
    .to_string();
    sqlx::query("UPDATE execution SET status='completed',summary=? WHERE id=?")
        .bind(output)
        .bind(&fixture.coordinator_execution_id)
        .execute(fixture.db.pool())
        .await
        .unwrap();
    let execution = ExecutionRepo::get_by_id(&*fixture.db, &fixture.coordinator_execution_id)
        .await
        .unwrap()
        .unwrap();
    service
        .complete_turn(&original_request, &execution)
        .await
        .unwrap();
    let decision_id: String = sqlx::query_scalar(
        "SELECT id FROM human_decision_request WHERE task_id=? AND state='open'",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    let decision = HumanDecisionRepo::get_human_decision_request(&*fixture.db, &decision_id)
        .await
        .unwrap()
        .unwrap();
    let coordination = TaskCoordinationRepo::get_task_coordination(&*fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    let human = HumanDecisionService::new(Arc::clone(&fixture.db), bus);
    // Even an owner and a valid "correct" answer cannot add a capture
    // to an ordinary review. The later answer must still succeed at v1.
    let rejected = human
        .answer_with_capture(
            AnswerDecisionInput {
                task_id: fixture.task_id.clone(),
                decision_id: decision_id.clone(),
                expected_version: decision.version,
                option_id: "correct".to_owned(),
                user_id: coordination.requested_by.clone().unwrap(),
                note: None,
            },
            Some(db::DevelopmentCapture {
                preparation_digest: "0".repeat(64),
                finding_id: fixture.finding_id.clone(),
                scope: "Collect synthetic development evidence".to_owned(),
            }),
        )
        .await;
    assert!(rejected.is_err());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM review_development_capture")
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    assert_eq!(count, 0);
    let answered = human
        .answer(AnswerDecisionInput {
            task_id: fixture.task_id.clone(),
            decision_id: decision_id.clone(),
            expected_version: decision.version,
            option_id: "keep_open".to_owned(),
            user_id: coordination.requested_by.clone().unwrap(),
            note: None,
        })
        .await
        .unwrap();
    let resume_id = answered.decision.resume_request_id.clone().unwrap();
    let canonical = sqlx::query("SELECT id,entity_type FROM domain_event WHERE event_type='task.coordination_requested' AND entity_id=?")
        .bind(&resume_id).fetch_one(fixture.db.pool()).await.unwrap();
    assert_eq!(
        canonical.get::<String, _>("entity_type"),
        "task_coordination_request"
    );
    let event_id: String = canonical.get("id");
    // Reproduce the historical producer defect, then freeze this evidence.
    sqlx::query("UPDATE domain_event SET entity_type='human_decision_request' WHERE id=?")
        .bind(&event_id)
        .execute(fixture.db.pool())
        .await
        .unwrap();
    let historical = DomainEventRepo::get_event(&*fixture.db, &event_id)
        .await
        .unwrap()
        .unwrap();
    let before = TaskCoordinationRepo::get_task_coordination(&*fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    // Paused dispatch must not repair or admit work.
    set_dispatch_paused(
        &fixture,
        true,
        coordination.requested_by.as_deref().unwrap(),
    )
    .await;
    service
        .process_pending_human_decision_resumes(10)
        .await
        .unwrap();
    let repair_key = format!("human-resume-event-recovery:{resume_id}");
    assert!(
        DomainEventRepo::get_event_by_dedupe(&*fixture.db, &repair_key)
            .await
            .unwrap()
            .is_none()
    );
    set_dispatch_paused(
        &fixture,
        false,
        coordination.requested_by.as_deref().unwrap(),
    )
    .await;
    // A changed authorization must also leave the old request untouched.
    sqlx::query("UPDATE task_coordination SET team_stale=1 WHERE task_id=?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .unwrap();
    service
        .process_pending_human_decision_resumes(10)
        .await
        .unwrap();
    assert!(
        DomainEventRepo::get_event_by_dedupe(&*fixture.db, &repair_key)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("UPDATE task_coordination SET team_stale=0 WHERE task_id=?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .unwrap();
    service
        .process_pending_human_decision_resumes(10)
        .await
        .unwrap();
    service
        .process_pending_human_decision_resumes(10)
        .await
        .unwrap();
    let repaired = DomainEventRepo::get_event_by_dedupe(&*fixture.db, &repair_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(repaired.entity_type, "task_coordination_request");
    assert_eq!(repaired.entity_id, resume_id);
    assert_eq!(repaired.causation_id.as_deref(), Some(event_id.as_str()));
    assert_eq!(repaired.payload_json, historical.payload_json);
    let preserved = DomainEventRepo::get_event(&*fixture.db, &event_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(preserved, historical);
    let after = TaskCoordinationRepo::get_task_coordination(&*fixture.db, &fixture.task_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.turn_count, before.turn_count);
    let bound = HumanDecisionRepo::get_human_decision_request(&*fixture.db, &decision_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bound.answered_option_id.as_deref(), Some("keep_open"));
    assert_eq!(bound.resume_request_id.as_deref(), Some(resume_id.as_str()));
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM task_coordination_request WHERE resumes_request_id=?",
    )
    .bind(&original_request.id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(count, 1);
}

async fn mixed_p2_finding(fixture: &Fixture) -> String {
    sqlx::query_scalar("SELECT id FROM review_finding WHERE report_artifact_id=? AND ordinal=1")
        .bind(&fixture.report_id)
        .fetch_one(fixture.db.pool())
        .await
        .expect("mixed fixture P2 finding reads")
}

async fn finish_range_triage(
    fixture: &Fixture,
    service: &TaskCoordinationService,
    request: &db::TaskCoordinationRequest,
    decisions: serde_json::Value,
) {
    let output = json!({
        "schema_version": 3,
        "request_id": request.id,
        "task_id": request.task_id,
        "authorization_version": request.authorization_version,
        "range_review": {
            "review_report_artifact_id": fixture.report_id,
            "report_digest": fixture.report_digest,
            "findings": decisions
        },
        "outputs": []
    })
    .to_string();
    let now = now_rfc3339();
    sqlx::query("UPDATE execution SET status='completed',summary=?,updated_at=? WHERE id=?")
        .bind(&output)
        .bind(&now)
        .bind(&fixture.coordinator_execution_id)
        .execute(fixture.db.pool())
        .await
        .expect("coordinator triage output persists");
    let execution = ExecutionRepo::get_by_id(&*fixture.db, &fixture.coordinator_execution_id)
        .await
        .expect("coordinator Execution reads")
        .expect("coordinator Execution exists");
    service
        .complete_turn(request, &execution)
        .await
        .expect("range triage completes");
    finish_coordinator_attempt(&fixture.db, &fixture.coordinator_execution_id).await;
}

async fn complete_keep_open_resume(
    fixture: &Fixture,
    service: &TaskCoordinationService,
    paused: &db::TaskCoordinationRequest,
) -> db::HumanDecisionRequest {
    complete_range_human_answer(fixture, service, paused, "keep_open").await
}

async fn complete_range_human_answer(
    fixture: &Fixture,
    service: &TaskCoordinationService,
    paused: &db::TaskCoordinationRequest,
    answer_option: &str,
) -> db::HumanDecisionRequest {
    complete_range_human_answer_with_note(fixture, service, paused, answer_option, None, false)
        .await
}

async fn complete_range_human_answer_with_note(
    fixture: &Fixture,
    service: &TaskCoordinationService,
    paused: &db::TaskCoordinationRequest,
    answer_option: &str,
    note: Option<&str>,
    simulate_owner_failure: bool,
) -> db::HumanDecisionRequest {
    complete_range_human_answer_with_policy(
        fixture,
        service,
        paused,
        answer_option,
        note,
        None,
        simulate_owner_failure.then_some("review_correction_owner_active"),
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn complete_range_human_answer_with_policy(
    fixture: &Fixture,
    service: &TaskCoordinationService,
    paused: &db::TaskCoordinationRequest,
    answer_option: &str,
    note: Option<&str>,
    policy_change: Option<ReviewPolicyDocument>,
    failure_code: Option<&str>,
    expect_retry: bool,
) -> db::HumanDecisionRequest {
    use db::{
        HumanDecisionRepo, TaskCoordinationRepo, TaskCoordinationRequestState,
        UpdateTaskCoordinationRequestState,
    };
    use services::human_decision_service::{AnswerDecisionInput, HumanDecisionService};

    let decision_id: String = sqlx::query_scalar(
        "SELECT id FROM human_decision_request
         WHERE task_id=? AND source_id=? AND state='open'",
    )
    .bind(&fixture.task_id)
    .bind(&paused.id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("open range question reads");
    let decision = HumanDecisionRepo::get_human_decision_request(&*fixture.db, &decision_id)
        .await
        .expect("decision reads")
        .expect("decision exists");
    let owner_id: String = sqlx::query_scalar(
        "SELECT owner_id FROM project WHERE id=(SELECT project_id FROM task WHERE id=?)",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("Project owner reads");
    let bus = Arc::new(EventBus::new(64));
    let human = HumanDecisionService::new(Arc::clone(&fixture.db), bus);
    let answered = human
        .answer(AnswerDecisionInput {
            task_id: fixture.task_id.clone(),
            decision_id,
            expected_version: decision.version,
            option_id: answer_option.to_owned(),
            user_id: owner_id.clone(),
            note: note.map(str::to_owned),
        })
        .await
        .expect("Human answer persists");
    let resume_id = answered
        .decision
        .resume_request_id
        .clone()
        .expect("Human answer binds its resume");
    let resume = TaskCoordinationRepo::get_task_coordination_request(&*fixture.db, &resume_id)
        .await
        .expect("resume reads")
        .expect("resume exists");
    let execution_id = new_uuid_v4();
    let owner = ActorRef::Human(owner_id);
    let coordinator_role: String = sqlx::query_scalar(
        "SELECT coordinator_task_role_id FROM task_coordination WHERE task_id=?",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    reserve_coordinator_attempt(
        &fixture.db,
        &fixture.task_id,
        &coordinator_role,
        &owner,
        &execution_id,
    )
    .await;
    ExecutionRepo::create(
        &*fixture.db,
        db::CreateExecution {
            id: execution_id.clone(),
            task_id: fixture.task_id.clone(),
            agent_id: None,
            actor_ref: Some(owner.clone()),
            role: "coordinator".to_owned(),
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
            executor_config_snapshot_json: None,
            workspace_id: None,
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("workspace-free resume Execution inserts");
    let now = now_rfc3339();
    let running = TaskCoordinationRepo::update_task_coordination_request(
        &*fixture.db,
        UpdateTaskCoordinationRequestState {
            id: resume.id.clone(),
            expected_version: resume.version,
            state: TaskCoordinationRequestState::Running,
            wake_id: None,
            execution_id: Some(execution_id.clone()),
            plan_artifact_id: None,
            failure_code: None,
            failure_message: None,
            completed_at: None,
            updated_at: now.clone(),
            event: Some(event(
                "task.coordination_request_state_changed",
                "task_coordination_request",
                &resume.id,
                &fixture.task_id,
                &owner,
            )),
        },
    )
    .await
    .expect("resume request binds running");
    let output = json!({
        "schema_version": 2,
        "request_id": running.id,
        "task_id": running.task_id,
        "authorization_version": running.authorization_version,
        "resumes_request_id": paused.id,
        "human_decision_id": answered.decision.id,
        "answered_option_id": answer_option,
        "range_review": {
            "review_report_artifact_id": fixture.report_id,
            "report_digest": fixture.report_digest,
            "decision": answer_option
        },
        "outputs": []
    })
    .to_string();
    sqlx::query("UPDATE execution SET status='completed',summary=?,updated_at=? WHERE id=?")
        .bind(&output)
        .bind(&now)
        .bind(&execution_id)
        .execute(fixture.db.pool())
        .await
        .expect("resume Execution completes");
    let execution = ExecutionRepo::get_by_id(&*fixture.db, &execution_id)
        .await
        .expect("resume Execution reads")
        .expect("resume Execution exists");
    if let Some(policy) = policy_change {
        let current =
            ReviewPolicyRepo::get_current_task_review_policy(&*fixture.db, &fixture.task_id)
                .await
                .unwrap()
                .unwrap();
        ReviewPolicyRepo::write_task_review_policy(
            &*fixture.db,
            WriteTaskReviewPolicy {
                task_id: fixture.task_id.clone(),
                expected_revision: Some(current.revision),
                policy,
                digest: digest('9'),
                source: ReviewPolicySource::Owner,
                created_by_user_id: owner.id().to_owned(),
                gate_revisions: Vec::new(),
                initial_bases: Vec::new(),
                events: Vec::new(),
                created_at: now_rfc3339(),
            },
        )
        .await
        .unwrap();
    }
    if let Some(failure_code) = failure_code {
        let failed = TaskCoordinationRepo::update_task_coordination_request(
            &*fixture.db,
            UpdateTaskCoordinationRequestState {
                id: running.id.clone(),
                expected_version: running.version,
                state: TaskCoordinationRequestState::Failed,
                wake_id: None,
                execution_id: None,
                plan_artifact_id: None,
                failure_code: Some(Some(failure_code.to_owned())),
                failure_message: Some(Some(
                    "a pending range correction already owns this finding".to_owned(),
                )),
                completed_at: Some(now_rfc3339()),
                updated_at: now_rfc3339(),
                event: None,
            },
        )
        .await
        .expect("historical effect failure persists");
        let recovery = service
            .saved_triage_recovery(&fixture.task_id, &failed.id, owner.id())
            .await
            .expect("saved Human continuation recovery reads");
        assert_eq!(recovery.can_retry, expect_retry, "{}", recovery.reason);
        if !expect_retry {
            let rejected = service
                .retry_saved_triage(
                    &fixture.task_id,
                    &failed.id,
                    owner.id(),
                    api_types::RetrySavedTriageRequest {
                        expected_task_version: recovery.task_version,
                        expected_request_version: recovery.request_version,
                        expected_limits_version: recovery.limits_version,
                        reason: "Must reject changed review authority".to_owned(),
                        idempotency_key: "incompatible-policy".to_owned(),
                    },
                )
                .await;
            assert!(
                rejected.is_err(),
                "database guard must also reject the retry"
            );
            finish_coordinator_attempt(&fixture.db, &execution_id).await;
            return answered.decision;
        }
        let result = service
            .retry_saved_triage(
                &fixture.task_id,
                &failed.id,
                owner.id(),
                api_types::RetrySavedTriageRequest {
                    expected_task_version: recovery.task_version,
                    expected_request_version: recovery.request_version,
                    expected_limits_version: recovery.limits_version,
                    reason: "Reuse existing corrections after the owner conflict fix".to_owned(),
                    idempotency_key: "human-resume-owner-recovery".to_owned(),
                },
            )
            .await
            .expect("saved Human effects apply without another model turn");
        assert_eq!(result.state, TaskCoordinationRequestState::Triaged);
        let preserved: String = sqlx::query_scalar(
            "SELECT failure_code FROM task_coordination_effect_retry WHERE request_id=?",
        )
        .bind(&failed.id)
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
        assert_eq!(preserved, failure_code);
    } else {
        service
            .complete_turn(&running, &execution)
            .await
            .expect("Human answer resume completes");
    }
    finish_coordinator_attempt(&fixture.db, &execution_id).await;
    answered.decision
}

#[tokio::test]
async fn mixed_range_triage_creates_p2_correction_while_p1_stays_human() {
    use db::ReviewLedgerRepo;

    let fixture = mixed_fixture().await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
    let original = request(&fixture).await;
    let p2 = mixed_p2_finding(&fixture).await;
    finish_range_triage(
        &fixture,
        &service,
        &original,
        json!([
            {
                "finding_id": fixture.finding_id,
                "disposition": "human",
                "rationale": "P1 needs an explicit Human decision",
                "instructions": ""
            },
            {
                "finding_id": p2,
                "disposition": "correct",
                "rationale": "The P2 nit is a bounded local correction",
                "instructions": "Fix the P2 nit on the attributed line"
            }
        ]),
    )
    .await;

    let p1_disposition: String = sqlx::query_scalar(
        "SELECT disposition FROM review_finding_triage WHERE finding_id=? AND request_id=?",
    )
    .bind(&fixture.finding_id)
    .bind(&original.id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("P1 triage persists");
    assert_eq!(p1_disposition, "human");
    let p2_disposition: String = sqlx::query_scalar(
        "SELECT disposition FROM review_finding_triage WHERE finding_id=? AND request_id=?",
    )
    .bind(&p2)
    .bind(&original.id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("P2 triage persists");
    assert_eq!(p2_disposition, "correct");

    let links: Vec<(String, String)> = sqlx::query_as(
        "SELECT finding_id, correction_work_unit_id FROM review_correction_link
         WHERE task_id=? AND report_artifact_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.report_id)
    .fetch_all(fixture.db.pool())
    .await
    .expect("correction links read");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].0, p2);
    let p1_links: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM review_correction_link WHERE finding_id=?")
            .bind(&fixture.finding_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("P1 link count reads");
    assert_eq!(p1_links, 0, "P1 must never become correction work");
    let work_unit: (String, Option<String>, Option<String>, i64) = sqlx::query_as(
        "SELECT role, assigned_actor_kind, assigned_actor_id, requires_integration
         FROM work_unit WHERE id=?",
    )
    .bind(&links[0].1)
    .fetch_one(fixture.db.pool())
    .await
    .expect("P2 correction WorkUnit reads");
    assert_eq!(work_unit.0, "implementer");
    assert_eq!(work_unit.1.as_deref(), Some("agent"));
    assert_eq!(work_unit.2.as_deref(), Some(fixture.agent_id.as_str()));
    assert_eq!(work_unit.3, 1);
    let scoped_repo: String =
        sqlx::query_scalar("SELECT repo_id FROM work_unit_repository WHERE work_unit_id=?")
            .bind(&links[0].1)
            .fetch_one(fixture.db.pool())
            .await
            .expect("correction repository scope reads");
    assert_eq!(scoped_repo, fixture.repo_id);

    let question: (String, String) = sqlx::query_as(
        "SELECT resume_binding_json, state FROM human_decision_request
         WHERE task_id=? AND source_id=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&fixture.task_id)
    .bind(&original.id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("Human question persists");
    assert_eq!(question.1, "open");
    let binding: serde_json::Value = serde_json::from_str(&question.0).expect("binding JSON");
    let human_ids = binding["source_subject"]["human_finding_ids"]
        .as_array()
        .expect("Human IDs bind");
    assert_eq!(human_ids.len(), 1);
    assert_eq!(human_ids[0].as_str(), Some(fixture.finding_id.as_str()));
    let finding = ReviewLedgerRepo::get_review_finding(&*fixture.db, &fixture.finding_id)
        .await
        .expect("bound finding reads")
        .expect("bound finding exists");
    let digest_pins = binding["source_subject"]["human_finding_digests"]
        .as_object()
        .expect("production question pins Human finding digests");
    assert_eq!(digest_pins.len(), human_ids.len());
    assert_eq!(
        digest_pins[&fixture.finding_id].as_str(),
        Some(finding.digest.as_str()),
        "the emitted binding pins the exact immutable finding digest"
    );
    let resolutions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM review_finding_resolution WHERE finding_id=?")
            .bind(&fixture.finding_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("P1 resolution count reads");
    assert_eq!(resolutions, 0, "P1 remains unresolved");
    let coverage = services::review_range::coverage::evaluate_coverage(
        &ReviewLedgerRepo::load_review_coverage_rows(
            &*fixture.db,
            &fixture.task_id,
            &fixture.repo_id,
        )
        .await
        .expect("coverage rows read"),
        &services::review_range::coverage::CommitFacts {
            candidate: fixture.head_commit.clone(),
            ancestors_of: [(
                fixture.head_commit.clone(),
                [("base-sha".to_owned()), (fixture.head_commit.clone())]
                    .into_iter()
                    .collect(),
            )]
            .into_iter()
            .collect(),
            distance_to_candidate: [("base-sha".to_owned(), 1)].into_iter().collect(),
            base_tree: "base-tree".to_owned(),
            candidate_tree: "head-tree".to_owned(),
        },
    );
    assert!(
        matches!(
            coverage.status,
            services::review_range::coverage::ReviewCoverageStatus::Blocked
                | services::review_range::coverage::ReviewCoverageStatus::FindingsOpen
        ),
        "the open P1 finding keeps review coverage blocked: {:?}",
        coverage.status
    );
    assert!(
        coverage.open_finding_ids.contains(&fixture.finding_id),
        "P1 remains an open coverage finding: {:?}",
        coverage.open_finding_ids
    );
}

#[tokio::test]
async fn keep_open_resume_records_hold_without_duplicating_correction_or_budget() {
    let fixture = mixed_fixture().await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
    let original = request(&fixture).await;
    let p2 = mixed_p2_finding(&fixture).await;
    finish_range_triage(
        &fixture,
        &service,
        &original,
        json!([
            {
                "finding_id": fixture.finding_id,
                "disposition": "human",
                "rationale": "P1 needs an explicit Human decision",
                "instructions": ""
            },
            {
                "finding_id": p2,
                "disposition": "correct",
                "rationale": "The P2 nit is a bounded local correction",
                "instructions": "Fix the P2 nit on the attributed line"
            }
        ]),
    )
    .await;
    let answered = complete_keep_open_resume(&fixture, &service, &original).await;
    assert_eq!(answered.answered_option_id.as_deref(), Some("keep_open"));
    let hold: (String, String, String) = sqlx::query_as(
        "SELECT id, finding_id, finding_digest FROM review_finding_hold WHERE task_id=?",
    )
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("keep_open hold persists");
    assert_eq!(hold.1, fixture.finding_id);
    assert_eq!(hold.2, digest('4'));
    let links: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM review_correction_link
         WHERE task_id=? AND report_artifact_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("correction link count reads");
    assert_eq!(links, 1, "keep_open must not duplicate the P2 correction");
    let rounds: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM review_rework_round WHERE task_id=? AND report_artifact_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("rework round count reads");
    assert_eq!(rounds, 1, "keep_open must not consume another rework round");
    let request_state: String =
        sqlx::query_scalar("SELECT state FROM task_coordination_request WHERE id=?")
            .bind(&original.id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("paused request state reads");
    assert_eq!(request_state, "triaged");
}

#[tokio::test]
async fn keep_open_survives_task_recovery_without_reauthorizing_corrections() {
    let fixture = mixed_fixture().await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
    let original = request(&fixture).await;
    finish_range_triage(
        &fixture,
        &service,
        &original,
        json!([{
            "finding_id": fixture.finding_id,
            "disposition": "human",
            "rationale": "Await independent evidence",
            "instructions": ""
        }]),
    )
    .await;
    let answer = complete_keep_open_resume(&fixture, &service, &original).await;
    // Blocking, metadata and recovery advanced Task.version in the incident.
    sqlx::query("UPDATE task SET version = version + 3 WHERE id = ?")
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .unwrap();
    let hold: String = sqlx::query_scalar(
        "SELECT id FROM review_finding_hold_current
         WHERE task_id = ? AND finding_id = ? AND decision_id = ?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.finding_id)
    .bind(&answer.id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("exact hold survives Task version drift");
    let receipt = db::CreateReviewFindingHoldUse {
        id: new_uuid_v4(),
        hold_id: hold,
        task_id: fixture.task_id.clone(),
        request_id: original.id.clone(),
        report_artifact_id: fixture.report_id.clone(),
        execution_id: fixture.coordinator_execution_id.clone(),
        authorization_version: original.authorization_version,
        finding_id: fixture.finding_id.clone(),
        created_at: now_rfc3339(),
    };
    db::ReviewLedgerRepo::record_review_finding_hold_use(&*fixture.db, receipt)
        .await
        .expect("write guard accepts the same hold");
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM review_range_correction_request_current WHERE request_id=?),
                (SELECT COUNT(*) FROM review_finding_resolution WHERE finding_id=?),
                (SELECT COUNT(*) FROM human_decision_request WHERE task_id=?),
                (SELECT COUNT(*) FROM review_rework_round WHERE task_id=?)",
    )
    .bind(&original.id)
    .bind(&fixture.finding_id)
    .bind(&fixture.task_id)
    .bind(&fixture.task_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 1, 0));
}

#[tokio::test]
async fn legacy_mixed_triage_recovery_creates_missing_p2_once_without_fake_answer() {
    use db::HumanDecisionRepo;

    let fixture = mixed_fixture().await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
    let original = request(&fixture).await;
    let p2 = mixed_p2_finding(&fixture).await;
    finish_range_triage(
        &fixture,
        &service,
        &original,
        json!([{
            "finding_id": fixture.finding_id,
            "disposition": "human",
            "rationale": "P1 needs an explicit Human decision",
            "instructions": ""
        }]),
    )
    .await;
    complete_keep_open_resume(&fixture, &service, &original).await;
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO review_finding_triage (
            finding_id, request_id, task_id, report_artifact_id, execution_id,
            authorization_version, disposition, rationale, instructions, created_at
         ) VALUES (?,?,?,?,?,?, 'correct', ?, ?, ?)",
    )
    .bind(&p2)
    .bind(&original.id)
    .bind(&fixture.task_id)
    .bind(&fixture.report_id)
    .bind(&fixture.coordinator_execution_id)
    .bind(original.authorization_version)
    .bind("Legacy triage recorded P2 as a bounded correction")
    .bind("Fix the P2 nit")
    .bind(&now)
    .execute(fixture.db.pool())
    .await
    .expect("legacy P2 correct triage row persists");

    let original_decision_id: String =
        sqlx::query_scalar("SELECT id FROM human_decision_request WHERE task_id=? AND source_id=?")
            .bind(&fixture.task_id)
            .bind(&original.id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("original keep_open decision reads");
    let original_decision =
        HumanDecisionRepo::get_human_decision_request(&*fixture.db, &original_decision_id)
            .await
            .expect("original decision reads")
            .expect("original decision exists");
    assert_eq!(original_decision.state, db::HumanDecisionState::Answered);
    assert_eq!(
        original_decision.answered_option_id.as_deref(),
        Some("keep_open")
    );

    let turns_before: i64 =
        sqlx::query_scalar("SELECT turn_count FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("turn count reads");

    assert!(
        service
            .process_pending_review_findings_requests(10)
            .await
            .expect("legacy recovery scan succeeds")
            >= 1
    );
    let links: Vec<String> = sqlx::query_scalar(
        "SELECT finding_id FROM review_correction_link
         WHERE task_id=? AND report_artifact_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.report_id)
    .fetch_all(fixture.db.pool())
    .await
    .expect("recovered links read");
    assert_eq!(links, vec![p2.clone()]);
    let hold_uses: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM review_finding_hold_use WHERE request_id=? AND finding_id=?",
    )
    .bind(&original.id)
    .bind(&fixture.finding_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("hold use count reads");
    assert_eq!(hold_uses, 1);
    let open_decisions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM human_decision_request
         WHERE task_id=? AND source_id=? AND state='open'",
    )
    .bind(&fixture.task_id)
    .bind(&original.id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("open decision count reads");
    assert_eq!(
        open_decisions, 0,
        "recovery never leaves or fakes a question"
    );
    let decision_after =
        HumanDecisionRepo::get_human_decision_request(&*fixture.db, &original_decision_id)
            .await
            .expect("decision rereads")
            .expect("decision exists");
    assert_eq!(decision_after.state, db::HumanDecisionState::Answered);
    assert_eq!(
        decision_after.answered_option_id.as_deref(),
        Some("keep_open")
    );
    let turns_after: i64 =
        sqlx::query_scalar("SELECT turn_count FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("turn count rereads");
    assert_eq!(
        turns_after, turns_before,
        "recovery is not a coordination turn"
    );
    let work_units: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT correction_work_unit_id) FROM review_correction_link
         WHERE task_id=? AND report_artifact_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("correction WorkUnit count reads");

    assert_eq!(
        service
            .process_pending_review_findings_requests(10)
            .await
            .expect("legacy recovery replay succeeds"),
        0
    );
    let links_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM review_correction_link
         WHERE task_id=? AND report_artifact_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("replayed links read");
    assert_eq!(links_after, 1);
    let work_units_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT correction_work_unit_id) FROM review_correction_link
         WHERE task_id=? AND report_artifact_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.report_id)
    .fetch_one(fixture.db.pool())
    .await
    .expect("replayed WorkUnit count reads");
    assert_eq!(work_units_after, work_units);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT turn_count FROM task_coordination WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .expect("final turn count reads"),
        turns_before
    );
}

#[tokio::test]
async fn human_correct_appends_only_the_human_finding_and_replays_once() {
    use db::{HumanDecisionRepo, ReviewLedgerRepo, TaskCoordinationRepo};
    let fixture = fixture_with_findings(true).await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
    let original = request(&fixture).await;
    let p2 = mixed_p2_finding(&fixture).await;
    finish_range_triage(&fixture, &service, &original, json!([
        {"finding_id": fixture.finding_id, "disposition": "human", "rationale": "Explicit Human correction decision required", "instructions": ""},
        {"finding_id": p2, "disposition": "correct", "rationale": "Authorized local correction", "instructions": "Fix the attributed P2 line"}
    ])).await;
    let note =
        "Reuse recorded evidence; prepare a plan before any AWS write. No permission expansion.";
    let decision = complete_range_human_answer_with_note(
        &fixture,
        &service,
        &original,
        "correct",
        Some(note),
        true,
    )
    .await;
    let correction_scope: String = sqlx::query_scalar(
        "SELECT unit.scope FROM work_unit unit JOIN review_correction_link link
         ON link.correction_work_unit_id=unit.id
         WHERE link.task_id=? AND link.finding_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.finding_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert!(
        correction_scope.contains(note),
        "Human constraints reach the new correction"
    );
    let batch: (String, String, String) = sqlx::query_as(
        "SELECT source_kind, source_id, finding_ids_json FROM review_correction_batch WHERE task_id=?"
    ).bind(&fixture.task_id).fetch_one(fixture.db.pool()).await.unwrap();
    assert_eq!(batch.0, "human_decision_correct");
    assert_eq!(batch.1, decision.id);
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&batch.2).unwrap(),
        vec![fixture.finding_id.clone()]
    );
    let links: Vec<(String, String)> = sqlx::query_as(
        "SELECT finding_id, correction_work_unit_id FROM review_correction_link WHERE task_id=? ORDER BY finding_id"
    ).bind(&fixture.task_id).fetch_all(fixture.db.pool()).await.unwrap();
    assert_eq!(links.len(), 2);
    assert_ne!(links[0].1, links[1].1);
    assert_eq!(
        ReviewLedgerRepo::count_review_rework_rounds(&*fixture.db, &fixture.task_id)
            .await
            .unwrap(),
        2
    );
    let resumed = HumanDecisionRepo::get_human_decision_request(&*fixture.db, &decision.id)
        .await
        .unwrap()
        .unwrap();
    let resume = TaskCoordinationRepo::get_task_coordination_request(
        &*fixture.db,
        resumed.resume_request_id.as_ref().unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    let execution = ExecutionRepo::get_by_id(&*fixture.db, resume.execution_id.as_ref().unwrap())
        .await
        .unwrap()
        .unwrap();
    service.complete_turn(&resume, &execution).await.unwrap();
    assert_eq!(
        ReviewLedgerRepo::count_review_rework_rounds(&*fixture.db, &fixture.task_id)
            .await
            .unwrap(),
        2
    );
    let links_after: Vec<(String, String)> = sqlx::query_as(
        "SELECT finding_id, correction_work_unit_id FROM review_correction_link WHERE task_id=? ORDER BY finding_id"
    ).bind(&fixture.task_id).fetch_all(fixture.db.pool()).await.unwrap();
    assert_eq!(
        links_after, links,
        "a replay preserves exact canonical links"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM review_finding_resolution WHERE task_id=?"
        )
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .unwrap(),
        0,
        "correction creation never resolves a finding"
    );
}

#[tokio::test]
async fn hold_use_rechecks_revoked_authority_at_the_write() {
    use db::ReviewLedgerRepo;
    let fixture = fixture_with_findings(true).await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
    let original = request(&fixture).await;
    let p2 = mixed_p2_finding(&fixture).await;
    finish_range_triage(&fixture, &service, &original, json!([
        {"finding_id": fixture.finding_id, "disposition": "human", "rationale": "Human evidence remains necessary", "instructions": ""},
        {"finding_id": p2, "disposition": "correct", "rationale": "Authorized local correction", "instructions": "Fix the attributed P2 line"}
    ])).await;
    complete_keep_open_resume(&fixture, &service, &original).await;
    let hold_id: String = sqlx::query_scalar(
        "SELECT id FROM review_finding_hold_current WHERE task_id=? AND finding_id=?",
    )
    .bind(&fixture.task_id)
    .bind(&fixture.finding_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    let receipt = db::CreateReviewFindingHoldUse {
        id: new_uuid_v4(),
        hold_id,
        task_id: fixture.task_id.clone(),
        request_id: original.id.clone(),
        report_artifact_id: fixture.report_id.clone(),
        execution_id: fixture.coordinator_execution_id.clone(),
        authorization_version: original.authorization_version,
        finding_id: fixture.finding_id.clone(),
        created_at: now_rfc3339(),
    };
    // Simulate revocation committing after the valid preflight above.
    sqlx::query("UPDATE task_coordination SET revoked_at=? WHERE task_id=?")
        .bind(now_rfc3339())
        .bind(&fixture.task_id)
        .execute(fixture.db.pool())
        .await
        .unwrap();
    let error = ReviewLedgerRepo::record_review_finding_hold_use(&*fixture.db, receipt)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("current valid hold"),
        "unexpected refusal: {error}"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM review_finding_hold_use WHERE task_id=?"
        )
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM review_finding_resolution WHERE task_id=?"
        )
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .unwrap(),
        0
    );
}

#[tokio::test]
async fn human_correct_budget_extension_reuses_exact_saved_answer_and_execution() {
    for saved_failure in [false, true] {
        let fixture = mixed_fixture().await;
        let service =
            TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
        let original = request(&fixture).await;
        let p2 = mixed_p2_finding(&fixture).await;
        finish_range_triage(&fixture, &service, &original, json!([
            {"finding_id": fixture.finding_id, "disposition": "human", "rationale": "Human decides P1", "instructions": ""},
            {"finding_id": p2, "disposition": "correct", "rationale": "Local fix", "instructions": "Fix P2"}
        ])).await;
        let mut policy = policy_document();
        policy.max_checkpoints_per_repo = 64;
        let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .unwrap();
        let decision = complete_range_human_answer_with_policy(
            &fixture,
            &service,
            &original,
            "correct",
            Some("Preserve Human constraints"),
            Some(policy),
            saved_failure.then_some("review.correction_batch_rejected"),
            true,
        )
        .await;
        let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution WHERE task_id=?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.db.pool())
            .await
            .unwrap();
        assert_eq!(
            after,
            before + 1,
            "only the original Human-resume Execution exists"
        );
        let batch: (String, String) = sqlx::query_as(
            "SELECT source_id,finding_ids_json FROM review_correction_batch WHERE task_id=?",
        )
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
        assert_eq!(batch.0, decision.id);
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&batch.1).unwrap(),
            vec![fixture.finding_id.clone()]
        );
        let links: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM review_correction_link WHERE task_id=?")
                .bind(&fixture.task_id)
                .fetch_one(fixture.db.pool())
                .await
                .unwrap();
        assert_eq!(links, 2, "one previous P2 and one exact Human-approved P1");
        let consumed: i64 =
            sqlx::query_scalar("SELECT consumed FROM task_rework_consumption WHERE task_id=?")
                .bind(&fixture.task_id)
                .fetch_one(fixture.db.pool())
                .await
                .unwrap();
        assert_eq!(
            consumed, 2,
            "checkpoint increase refunds no correction budget"
        );
    }
}

#[tokio::test]
async fn human_correct_budget_extension_rejects_other_policy_changes_and_unrelated_failures() {
    for change in [
        "risk",
        "quorum",
        "human",
        "role",
        "trigger",
        "decrease",
        "unrelated_failure",
    ] {
        let fixture = mixed_fixture().await;
        let service =
            TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
        let original = request(&fixture).await;
        let p2 = mixed_p2_finding(&fixture).await;
        finish_range_triage(&fixture, &service, &original, json!([
            {"finding_id": fixture.finding_id, "disposition": "human", "rationale": "Human decides P1", "instructions": ""},
            {"finding_id": p2, "disposition": "correct", "rationale": "Local fix", "instructions": "Fix P2"}
        ])).await;
        let mut policy = policy_document();
        policy.max_checkpoints_per_repo = 64;
        match change {
            "risk" => policy.risk_class = ReviewRiskClass::R2,
            "quorum" => policy.required_reviewers = 2,
            "human" => policy.require_human = true,
            "role" => policy.reviewer_role = "different-reviewer".to_owned(),
            "trigger" => policy.coordinator_may_request = false,
            "decrease" => policy.max_checkpoints_per_repo = 6,
            _ => {}
        }
        let decision = complete_range_human_answer_with_policy(
            &fixture,
            &service,
            &original,
            "correct",
            None,
            Some(policy),
            Some(if change == "unrelated_failure" {
                "coordination.plan_invalid"
            } else {
                "review.correction_batch_rejected"
            }),
            false,
        )
        .await;
        let stored = db::HumanDecisionRepo::get_human_decision_request(&*fixture.db, &decision.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.answered_option_id.as_deref(), Some("correct"));
        let batches: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM review_correction_batch WHERE task_id=?")
                .bind(&fixture.task_id)
                .fetch_one(fixture.db.pool())
                .await
                .unwrap();
        assert_eq!(
            batches, 0,
            "{change} must not create Human correction effects"
        );
        let owner: String = sqlx::query_scalar(
            "SELECT owner_id FROM project WHERE id=(SELECT project_id FROM task WHERE id=?)",
        )
        .bind(&fixture.task_id)
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
        let overview = service.overview(&fixture.task_id, &owner).await.unwrap();
        assert!(
            overview
                .blockers
                .iter()
                .any(|blocker| blocker.code == "coordination.human_continuation_failed"),
            "failed answered continuation stays visible: {change}"
        );
    }
}

#[tokio::test]
async fn evidence_wait_preserves_p1_without_spending_rework_or_asking_for_correction() {
    use db::ReviewLedgerRepo;

    let fixture = fixture().await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
    let original = request(&fixture).await;
    let condition = "A recorded response is available for independent verification.";
    finish_range_triage(
        &fixture,
        &service,
        &original,
        json!([{
            "finding_id": fixture.finding_id,
            "disposition": "wait_for_evidence",
            "rationale": "The missing recording requires a separately approved operation.",
            "instructions": condition
        }]),
    )
    .await;
    let receipts = ReviewLedgerRepo::list_review_finding_triage(&*fixture.db, &fixture.finding_id)
        .await
        .unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipts[0].disposition,
        db::ReviewFindingDisposition::WaitForEvidence
    );
    assert_eq!(receipts[0].instructions, condition);
    let summary =
        services::TaskReworkService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)))
            .list_review_triage(&fixture.task_id)
            .await
            .unwrap();
    assert_eq!(
        summary[0].disposition,
        api_types::TaskReviewDisposition::WaitForEvidence
    );
    assert_eq!(summary[0].instructions, condition);
    let actions: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM review_correction_link WHERE finding_id=?1)
              + (SELECT COUNT(*) FROM review_finding_resolution WHERE finding_id=?1)
              + (SELECT COUNT(*) FROM review_finding_triage WHERE finding_id=?1)
              + (SELECT COUNT(*) FROM review_rework_round WHERE report_artifact_id=?2)
              + (SELECT COUNT(*) FROM human_decision_request WHERE source_id=?3)",
    )
    .bind(&fixture.finding_id)
    .bind(&fixture.report_id)
    .bind(&original.id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(actions, 0);
    assert!(sqlx::query(
        "UPDATE review_finding_wait SET instructions='changed' WHERE finding_id=?"
    )
    .bind(&fixture.finding_id)
    .execute(fixture.db.pool())
    .await
    .is_err());
}

#[tokio::test]
async fn design_wait_is_excluded_from_the_sibling_correction() {
    let fixture = mixed_fixture().await;
    let service =
        TaskCoordinationService::new(Arc::clone(&fixture.db), Arc::new(EventBus::new(64)));
    let original = request(&fixture).await;
    let p2 = mixed_p2_finding(&fixture).await;
    finish_range_triage(
        &fixture,
        &service,
        &original,
        json!([
            {
                "finding_id": fixture.finding_id,
                "disposition": "wait_for_design",
                "rationale": "A contract is missing.",
                "instructions": "The approved contract defines the expected result."
            },
            {
                "finding_id": p2,
                "disposition": "correct",
                "rationale": "An independent local defect",
                "instructions": "Fix the P2 nit on the attributed line"
            }
        ]),
    )
    .await;
    let linked: Vec<String> = sqlx::query_scalar(
        "SELECT finding_id FROM review_correction_link WHERE report_artifact_id=?",
    )
    .bind(&fixture.report_id)
    .fetch_all(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(linked, vec![p2]);
    let waits: Vec<String> = sqlx::query_scalar(
        "SELECT finding_id FROM review_finding_wait WHERE request_id=? AND disposition='wait_for_design'",
    )
    .bind(&original.id)
    .fetch_all(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(waits, vec![fixture.finding_id.clone()]);
}
