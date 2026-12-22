//! V184/V185 review ranges: migration preservation, guards, the transactional
//! ledger writers, fail-closed merge readiness and Project teardown.
//!
//! Fixtures drop admission triggers unrelated to the behaviour under test (as
//! the V178 tests do) so rows can be seeded directly; the guards being tested
//! are always left installed.

use super::{
    authorized_agent_execution_snapshot, copy_migrations_through, ensure_task_role,
    insert_test_work_unit, multirepo_seed_repo, multirepo_seed_task, seed_agent,
    seed_agent_task_role_member, seed_owned_daemon, seed_project, seed_user, sqlite_db,
};
use crate::{
    create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations, run_migrations_from,
    ActivateReviewCheckpoint, ActorKind, ActorRef, AgentRepo, AgentStatus,
    ApplyReviewCorrectionBatch, ApplyReviewCorrections, ArtifactKind, ArtifactStorageKind,
    BatchReportRepairState, ClaimOrchestratorWake, CollaborationRepo, CreateAgent, CreateArtifact,
    CreateDecision, CreateDomainEvent, CreateExecution, CreateOrchestratorWake, CreateProposal,
    CreateReviewCorrectionBatch, CreateRoleMembership, CreateTask, CreateWorkUnit,
    CreateWorkUnitExecution, CreateWorkspace, DbError, DecisionOutcome, DomainEvent,
    DomainEventRepo, ExecutionRepo, ExecutionStatus, HumanDecisionRepo, IngestRangeReport,
    OrchestratorWakeRepo, PageRequest, ProjectRepo, ProposalTarget, ProposalTargetKind,
    ReserveOrchestratorWakeExecution, ReviewAttributionKind, ReviewBaseSource, ReviewCheckpoint,
    ReviewCheckpointReason, ReviewCheckpointRepo, ReviewCheckpointState,
    ReviewCorrectionBatchSource, ReviewCorrectionLink, ReviewFinding, ReviewFindingFilter,
    ReviewFindingLocation, ReviewFindingResolution, ReviewFindingSeverity, ReviewHumanDecision,
    ReviewLedgerRepo, ReviewLocationAttribution, ReviewPolicyDocument, ReviewPolicyRepo,
    ReviewPolicySource, ReviewRange, ReviewRangeContributor, ReviewRangeReport,
    ReviewRangeReportRepo, ReviewResolutionOutcome, ReviewReworkRound, ReviewRiskClass,
    ReviewSizeThreshold, ReviewTriggerMode, ReviewVerdict, RoleMembershipRepo,
    RoleMembershipStatus, SortBy, SortOrder, SqliteDb, TaskDispatchOperation, TaskDispatchState,
    TaskLifecycleRepo, TaskLifecycleState, TaskRepo, TaskRepositoryRole, TaskRepositorySetRepo,
    TaskRepositoryWrite, TaskRoleRepo, TransitionTaskDispatch, UpdateProject,
    UpsertQueuedReviewCheckpoint, WorkUnitExecutionRepo, WorkUnitReviewRange, WorkspaceRepo,
    WorkspaceStatus, WriteProjectReviewPolicy, WriteTaskReviewPolicy,
};
use sqlx::SqlitePool;

fn digest(character: char) -> String {
    character.to_string().repeat(64)
}

fn canonical_policy_digest(document: &ReviewPolicyDocument) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(
        serde_json::to_vec(document).expect("review policy serializes"),
    ))
}

fn event(task_id: &str, user_id: &str, entity_id: &str) -> CreateDomainEvent {
    CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "review_range.fixture".to_owned(),
        entity_type: "review_fixture".to_owned(),
        entity_id: entity_id.to_owned(),
        actor_type: "human".to_owned(),
        actor_id: Some(user_id.to_owned()),
        scope_type: "task".to_owned(),
        scope_id: task_id.to_owned(),
        correlation_id: task_id.to_owned(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: None,
        payload_json: "{}".to_owned(),
        created_at: now_rfc3339(),
    }
}

async fn seed_daemon_agent(db: &SqliteDb, name: &str, owner_id: &str, daemon_id: &str) -> String {
    let now = now_rfc3339();
    let agent_id = new_uuid_v4();
    AgentRepo::create(
        db,
        CreateAgent {
            id: agent_id.clone(),
            name: name.to_owned(),
            description: None,
            executor_type: "shell".to_owned(),
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: "[]".to_owned(),
            config_json: "{}".to_owned(),
            credential_ref: None,
            daemon_id: Some(daemon_id.to_owned()),
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id: Some(owner_id.to_owned()),
            visibility: "global".to_owned(),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("daemon-backed Agent creates");
    agent_id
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
        max_checkpoints_per_repo: 64,
    }
}

async fn execute<'q>(
    pool: &SqlitePool,
    sql: &'q str,
    binds: &[&'q str],
) -> Result<(), sqlx::Error> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.execute(pool).await.map(|_| ())
}

async fn ok(pool: &SqlitePool, sql: &str, binds: &[&str]) {
    execute(pool, sql, binds)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn count(pool: &SqlitePool, sql: &str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
}

fn assert_rejected(result: Result<(), sqlx::Error>, expected: &str) {
    let error = result.expect_err("statement must be rejected");
    assert!(
        error.to_string().contains(expected),
        "expected `{expected}`, got `{error}`"
    );
}

/// Drops the table's triggers except `keep` and the coverage revision bumps.
async fn drop_triggers(pool: &SqlitePool, table: &str, keep: &[&str]) {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?",
    )
    .bind(table)
    .fetch_all(pool)
    .await
    .expect("triggers list");
    for name in names {
        if keep.contains(&name.as_str()) || name.starts_with("review_coverage_bump") {
            continue;
        }
        ok(pool, &format!("DROP TRIGGER {name}"), &[]).await;
    }
}

/// Seeds a repository-backed Task without the automatic default a current
/// creation would receive, then attaches the repository. This is the shape of a
/// Task created before review defaults existed.
async fn seed_existing_repository_task(db: &SqliteDb, project_id: &str, repo_id: &str) -> String {
    let now = now_rfc3339();
    let task_id = new_uuid_v4();
    TaskRepo::create(
        db,
        CreateTask {
            id: task_id.clone(),
            project_id: project_id.to_owned(),
            repo_id: None,
            repositories: Vec::new(),
            parent_task_id: None,
            title: "Existing repository Task".to_owned(),
            description: None,
            lifecycle_state: TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("existing Task creates without a review default");
    sqlx::query("UPDATE task SET repo_id = ? WHERE id = ?")
        .bind(repo_id)
        .bind(&task_id)
        .execute(db.pool())
        .await
        .expect("existing Task repository attaches");
    task_id
}

async fn add_formal_review_default(db: &SqliteDb, project_id: &str, role: &str) {
    let now = now_rfc3339();
    ok(
        db.pool(),
        "INSERT INTO project_task_role_default_role (
             project_id, role, coordination_mode, configuration_json, created_at, updated_at
         ) VALUES (?, ?, 'partitioned', ?, ?, ?)",
        &[
            project_id,
            role,
            r#"{"schema_version":1,"display_label":null,"capabilities":["formal_review"],"rework":null}"#,
            &now,
            &now,
        ],
    )
    .await;
}

async fn seed_new_repository_task(db: &SqliteDb, project_id: &str, repo_id: &str) -> String {
    multirepo_seed_task(
        db,
        project_id,
        repo_id,
        vec![TaskRepositoryWrite {
            repo_id: repo_id.to_owned(),
            role: TaskRepositoryRole::Primary,
        }],
    )
    .await
}

struct World {
    db: SqliteDb,
    owner: String,
    project: String,
    repo: String,
    task: String,
    producer: String,
    reviewer: String,
    reviewer_role: String,
    reviewer_membership: String,
    producer_unit: String,
    workspace: String,
}

const EXECUTION_GUARDS: [&str; 4] = [
    "work_unit_review_independent_execution",
    "work_unit_range_review_independent_execution",
    "range_review_session_isolation_insert",
    "range_review_session_isolation_update",
];

async fn world() -> World {
    world_keeping(&EXECUTION_GUARDS).await
}

async fn world_keeping(execution_guards: &[&str]) -> World {
    world_on(sqlite_db().await, execution_guards).await
}

async fn world_from_migrations(limit: i64) -> World {
    let migrations = tempfile::tempdir().expect("migration directory");
    copy_migrations_through(limit, migrations.path());
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations_from(&pool, migrations.path())
        .await
        .expect("baseline migrations run");
    world_on(SqliteDb::new(pool), &EXECUTION_GUARDS).await
}

async fn world_on(db: SqliteDb, execution_guards: &[&str]) -> World {
    let owner = seed_user(&db).await;
    let project = seed_project(&db, "Review ranges", Some(owner.clone())).await;
    let now = now_rfc3339();
    ok(
        db.pool(),
        "INSERT OR IGNORE INTO project_member (id, project_id, user_id, role, created_at, updated_at)
         VALUES (?, ?, ?, 'owner', ?, ?)",
        &[&new_uuid_v4(), &project, &owner, &now, &now],
    )
    .await;
    let repo = multirepo_seed_repo(&db, &project, "review-primary").await;
    let task = seed_existing_repository_task(&db, &project, &repo).await;
    TaskRepositorySetRepo::get_current(&db, &task)
        .await
        .expect("repository set initializes")
        .expect("Task exists");
    let producer = seed_agent(&db, "range producer", "global", None).await;
    let reviewer_daemon = seed_owned_daemon(&db, &owner).await;
    let reviewer = seed_daemon_agent(&db, "range reviewer", &owner, &reviewer_daemon).await;
    seed_agent_task_role_member(&db, &task, "implementer", &producer).await;
    let producer_unit =
        insert_test_work_unit(&db, &task, &producer, "implementer", true, Some(&producer)).await;
    ensure_task_role(&db, &task, "reviewer").await;
    let reviewer_role: String =
        sqlx::query_scalar("SELECT id FROM task_role WHERE task_id = ? AND role = 'reviewer'")
            .bind(&task)
            .fetch_one(db.pool())
            .await
            .expect("reviewer role");
    ok(
        db.pool(),
        "UPDATE task_role_capability_configuration SET configuration_json = ?
         WHERE task_role_id = ?",
        &[
            r#"{"schema_version":1,"display_label":null,"capabilities":["formal_review"],"rework":null}"#,
            &reviewer_role,
        ],
    )
    .await;
    let reviewer_membership = new_uuid_v4();
    RoleMembershipRepo::add(
        &db,
        CreateRoleMembership {
            id: reviewer_membership.clone(),
            task_role_id: reviewer_role.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: reviewer.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("reviewer membership");
    drop_triggers(db.pool(), "execution", execution_guards).await;
    for table in [
        "execution_task_role_authority",
        "harness_session",
        "work_unit_integration",
        "work_unit_repository_integration",
    ] {
        drop_triggers(db.pool(), table, &[]).await;
    }
    let workspace = WorkspaceRepo::create(
        &db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: task.clone(),
            repo_id: repo.clone(),
            worktree_path: "/tmp/forge-review-range-integration".to_owned(),
            branch: "integration/main".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("base-sha".to_owned()),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("integration workspace")
    .id;
    World {
        db,
        owner,
        project,
        repo,
        task,
        producer,
        reviewer,
        reviewer_role,
        reviewer_membership,
        producer_unit,
        workspace,
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_execution(
    w: &World,
    id: &str,
    role: &str,
    actor_kind: &str,
    actor_id: &str,
    work_unit_id: &str,
    status: &str,
    session: Option<&str>,
) -> Result<(), sqlx::Error> {
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO execution (
            id, task_id, role, status, actor_kind, actor_id, agent_id,
            work_unit_id, work_unit_version, harness_session_id, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?)",
    )
    .bind(id)
    .bind(&w.task)
    .bind(role)
    .bind(status)
    .bind(actor_kind)
    .bind(actor_id)
    .bind((actor_kind == "agent").then_some(actor_id))
    .bind(work_unit_id)
    .bind(session)
    .bind(&now)
    .bind(&now)
    .execute(w.db.pool())
    .await
    .map(|_| ())
}

async fn insert_session(w: &World, agent: &str, predecessor: Option<&str>) -> String {
    let id = new_uuid_v4();
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO harness_session (
            id, agent_id, harness_kind, predecessor_session_id, created_at, updated_at
         ) VALUES (?, ?, 'shell', ?, ?, ?)",
    )
    .bind(&id)
    .bind(agent)
    .bind(predecessor)
    .bind(&now)
    .bind(&now)
    .execute(w.db.pool())
    .await
    .expect("harness session");
    id
}

/// One successful repository integration ending at `head`.
async fn integrate(w: &World, execution_id: &str, head: &str) -> String {
    let parent = new_uuid_v4();
    let child = new_uuid_v4();
    let now = now_rfc3339();
    ok(
        w.db.pool(),
        "INSERT INTO work_unit_integration (
            id, task_id, work_unit_id, execution_id, source_workspace_id, source_branch,
            source_sha, target_workspace_id, target_branch, target_before_sha,
            target_after_sha, operation_idempotency_key, outcome, started_at, finished_at,
            created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 'work', ?, ?, 'integration/main', 'base-sha', ?, ?,
                   'success', ?, ?, ?, ?)",
        &[
            &parent,
            &w.task,
            &w.producer_unit,
            execution_id,
            &w.workspace,
            head,
            &w.workspace,
            head,
            &parent,
            &now,
            &now,
            &now,
            &now,
        ],
    )
    .await;
    ok(
        w.db.pool(),
        "INSERT INTO work_unit_repository_integration (
            id, work_unit_integration_id, task_id, work_unit_id, execution_id,
            repository_set_revision, repo_id, source_workspace_id, source_branch, source_sha,
            target_workspace_id, target_branch, target_before_sha, target_after_sha, outcome,
            started_at, finished_at, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 1, ?, ?, 'work', ?, ?, 'integration/main', 'base-sha', ?,
                   'success', ?, ?, ?, ?)",
        &[
            &child,
            &parent,
            &w.task,
            &w.producer_unit,
            execution_id,
            &w.repo,
            &w.workspace,
            head,
            &w.workspace,
            head,
            &now,
            &now,
            &now,
            &now,
        ],
    )
    .await;
    child
}

fn policy_write(w: &World, expected: Option<i64>, character: char) -> WriteTaskReviewPolicy {
    WriteTaskReviewPolicy {
        task_id: w.task.clone(),
        expected_revision: expected,
        policy: policy_document(),
        digest: digest(character),
        source: ReviewPolicySource::Owner,
        created_by_user_id: w.owner.clone(),
        gate_revisions: Vec::new(),
        initial_bases: Vec::new(),
        events: Vec::new(),
        created_at: now_rfc3339(),
    }
}

fn queued(w: &World, head: &str, reason: ReviewCheckpointReason) -> UpsertQueuedReviewCheckpoint {
    let now = now_rfc3339();
    UpsertQueuedReviewCheckpoint {
        checkpoint: ReviewCheckpoint {
            id: new_uuid_v4(),
            task_id: w.task.clone(),
            repo_id: w.repo.clone(),
            state: ReviewCheckpointState::Queued,
            reasons: vec![reason],
            attempt: 1,
            base_commit: None,
            head_commit: head.to_owned(),
            range_id: None,
            policy_revision: 1,
            blocked_code: None,
            blocked_detail_json: None,
            version: 1,
            created_at: now.clone(),
            updated_at: now,
        },
        request: None,
        supersede: Vec::new(),
        events: Vec::new(),
    }
}

async fn coverage_revision(w: &World) -> i64 {
    ReviewLedgerRepo::load_review_coverage_rows(&w.db, &w.task, &w.repo)
        .await
        .expect("coverage rows")
        .state_revision
}

struct Activated {
    checkpoint: ReviewCheckpoint,
    range: ReviewRange,
    review_unit: String,
    producer_execution: String,
    integration: String,
}

async fn activation(
    w: &World,
    checkpoint: &ReviewCheckpoint,
    integration: &str,
    contributors: &[(&str, ActorRef)],
) -> ActivateReviewCheckpoint {
    let now = now_rfc3339();
    let range_id = new_uuid_v4();
    let review_unit = new_uuid_v4();
    ActivateReviewCheckpoint {
        checkpoint_id: checkpoint.id.clone(),
        expected_version: checkpoint.version,
        expected_coverage_revision: coverage_revision(w).await,
        expected_context_revision: None,
        range: ReviewRange {
            id: range_id.clone(),
            task_id: w.task.clone(),
            repo_id: w.repo.clone(),
            repository_set_revision: 1,
            base_commit: "base-sha".to_owned(),
            head_commit: checkpoint.head_commit.clone(),
            base_tree: "base-tree".to_owned(),
            head_tree: "head-tree".to_owned(),
            range_digest: digest('1'),
            integration_workspace_id: w.workspace.clone(),
            head_integration_id: integration.to_owned(),
            created_at: now.clone(),
        },
        contributors: contributors
            .iter()
            .map(|(execution, actor)| ReviewRangeContributor {
                id: new_uuid_v4(),
                task_id: w.task.clone(),
                range_id: range_id.clone(),
                work_unit_id: Some(w.producer_unit.clone()),
                execution_id: Some((*execution).to_owned()),
                attribution_id: None,
                actor: actor.clone(),
                created_at: now.clone(),
            })
            .collect(),
        work_unit: CreateWorkUnit {
            id: review_unit.clone(),
            task_id: w.task.clone(),
            parent_work_unit_id: None,
            title: "Review range".to_owned(),
            scope: "Review the exact frozen range".to_owned(),
            execution_instructions: None,
            role: "reviewer".to_owned(),
            assigned_actor: None,
            requires_integration: false,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: vec![w.repo.clone()],
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: ActorRef::Human(w.owner.clone()),
            created_at: now.clone(),
        },
        review_range: WorkUnitReviewRange {
            review_work_unit_id: review_unit,
            task_id: w.task.clone(),
            checkpoint_id: checkpoint.id.clone(),
            range_id,
            repo_id: w.repo.clone(),
            input_findings: Vec::new(),
            input_findings_digest: digest('2'),
            created_at: now.clone(),
        },
        updated_at: now,
        events: Vec::new(),
    }
}

/// Policy, an Agent and a Human contribution, one integration and an active
/// (`pending`) checkpoint.
async fn activated(w: &World) -> Activated {
    ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(w, None, 'a'))
        .await
        .expect("policy");
    let producer_execution = new_uuid_v4();
    insert_execution(
        w,
        &producer_execution,
        "implementer",
        "agent",
        &w.producer,
        &w.producer_unit,
        "completed",
        None,
    )
    .await
    .expect("producer execution");
    let human_execution = new_uuid_v4();
    insert_execution(
        w,
        &human_execution,
        "implementer",
        "human",
        &w.owner,
        &w.producer_unit,
        "completed",
        None,
    )
    .await
    .expect("Human contributor execution");
    let integration = integrate(w, &producer_execution, "head-sha").await;
    let checkpoint = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
        &w.db,
        queued(w, "head-sha", ReviewCheckpointReason::Baseline),
    )
    .await
    .expect("queued checkpoint");
    let input = activation(
        w,
        &checkpoint,
        &integration,
        &[
            (
                producer_execution.as_str(),
                ActorRef::Agent(w.producer.clone()),
            ),
            (human_execution.as_str(), ActorRef::Human(w.owner.clone())),
        ],
    )
    .await;
    let range = input.range.clone();
    let review_unit = input.work_unit.id.clone();
    let checkpoint = ReviewCheckpointRepo::activate_review_checkpoint(&w.db, input.clone())
        .await
        .expect("activation");
    let replay = ReviewCheckpointRepo::activate_review_checkpoint(&w.db, input)
        .await
        .expect("activation replay");
    assert_eq!(replay, checkpoint);
    Activated {
        checkpoint,
        range,
        review_unit,
        producer_execution,
        integration,
    }
}

struct Reported {
    report_artifact: String,
    p0: ReviewFinding,
    p1: ReviewFinding,
}

async fn reported(w: &World, active: &Activated) -> Reported {
    let artifact_count_before = count(w.db.pool(), "SELECT COUNT(*) FROM artifact").await;
    let execution = new_uuid_v4();
    insert_execution(
        w,
        &execution,
        "reviewer",
        "agent",
        &w.reviewer,
        &active.review_unit,
        "running",
        None,
    )
    .await
    .expect("reviewer execution");
    let now = now_rfc3339();
    ok(
        w.db.pool(),
        "INSERT INTO execution_task_role_authority (
            execution_id, task_role_id, task_role_version, configuration_json,
            capabilities_json, membership_id, actor_kind, actor_id, source, captured_at
         ) VALUES (?, ?, 1, '{}', '[\"formal_review\"]', ?, 'agent', ?, 'admission', ?)",
        &[
            &execution,
            &w.reviewer_role,
            &w.reviewer_membership,
            &w.reviewer,
            &now,
        ],
    )
    .await;
    let artifact_id = new_uuid_v4();
    let content = serde_json::json!({
        "kind": "review_report", "verdict": "request_changes", "summary": "two findings",
        "criteria": [], "questions": [], "evidence_considered": [], "findings": [],
        "resolutions": [],
        "subject": {
            "task_id": w.task, "review_execution_id": execution, "workspace_id": null,
            "base_commit_sha": null, "head_commit_sha": null,
            "workspace_snapshot_digest": null, "kind": "commit_range",
            "checkpoint_id": active.checkpoint.id,
            "range": {"id": active.range.id, "range_digest": active.range.range_digest}
        }
    })
    .to_string();
    let artifact = CreateArtifact {
        id: artifact_id.clone(),
        task_id: w.task.clone(),
        kind: ArtifactKind::ReviewReport,
        storage_kind: ArtifactStorageKind::Inline,
        content: Some(content),
        content_ref: None,
        metadata_json: "{}".to_owned(),
        digest: Some(digest('3')),
        producer_execution_id: execution.clone(),
        created_at: now.clone(),
    };
    // The generic writer cannot record a range report without its ledger.
    let generic = CollaborationRepo::create_execution_artifact_output(
        &w.db,
        artifact.clone(),
        event(&w.task, &w.owner, &artifact_id),
    )
    .await
    .expect_err("generic ReviewReport writer rejects a range review");
    assert!(matches!(generic, DbError::Check(_)));
    let finding = |ordinal: i64, severity: ReviewFindingSeverity| ReviewFinding {
        id: new_uuid_v4(),
        task_id: w.task.clone(),
        repo_id: w.repo.clone(),
        range_id: active.range.id.clone(),
        report_artifact_id: artifact_id.clone(),
        ordinal,
        label: format!("F-{ordinal}"),
        severity,
        title: "title".to_owned(),
        evidence: "evidence".to_owned(),
        invariant: None,
        anchor_commit: active.range.head_commit.clone(),
        digest: digest('4'),
        created_at: now.clone(),
    };
    let p0 = finding(0, ReviewFindingSeverity::P0);
    let p1 = finding(1, ReviewFindingSeverity::P1);
    let location = ReviewFindingLocation {
        finding_id: p1.id.clone(),
        task_id: w.task.clone(),
        ordinal: 0,
        path: "src/lib.rs".to_owned(),
        line_start: Some(1),
        line_end: Some(2),
        attribution: ReviewLocationAttribution {
            kind: ReviewAttributionKind::Unattributed,
            work_unit_id: None,
            execution_id: None,
            actor: None,
            commit_sha: None,
            integration_id: None,
            line_count: 0,
        },
    };
    let ingest = IngestRangeReport {
        report: ReviewRangeReport {
            report_artifact_id: artifact_id.clone(),
            task_id: w.task.clone(),
            repo_id: w.repo.clone(),
            range_id: active.range.id.clone(),
            checkpoint_id: active.checkpoint.id.clone(),
            review_work_unit_id: active.review_unit.clone(),
            execution_id: execution.clone(),
            actor: ActorRef::Agent(w.reviewer.clone()),
            verdict: ReviewVerdict::RequestChanges,
            report_digest: digest('3'),
            created_at: now,
        },
        findings: vec![
            (p0.clone(), Vec::new()),
            (p1.clone(), vec![location.clone()]),
        ],
        resolutions: Vec::new(),
        expected_checkpoint_version: active.checkpoint.version,
        next_checkpoint_state: ReviewCheckpointState::Reviewed,
        blocked_code: None,
        events: Vec::new(),
    };
    let stale = IngestRangeReport {
        expected_checkpoint_version: active.checkpoint.version + 1,
        ..ingest.clone()
    };
    let stale = ReviewRangeReportRepo::ingest_range_review_report(
        &w.db,
        artifact.clone(),
        Vec::new(),
        Vec::new(),
        event(&w.task, &w.owner, &artifact_id),
        stale,
    )
    .await
    .expect_err("stale checkpoint version");
    assert!(matches!(stale, DbError::VersionConflict));
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM artifact").await,
        artifact_count_before,
        "a rejected report writes nothing"
    );
    let before = coverage_revision(w).await;
    let write = ReviewRangeReportRepo::ingest_range_review_report(
        &w.db,
        artifact.clone(),
        Vec::new(),
        Vec::new(),
        event(&w.task, &w.owner, &artifact_id),
        ingest.clone(),
    )
    .await
    .expect("range report ingests");
    assert!(write.event.is_some());
    assert!(coverage_revision(w).await > before);
    let replay = ReviewRangeReportRepo::ingest_range_review_report(
        &w.db,
        artifact,
        Vec::new(),
        Vec::new(),
        event(&w.task, &w.owner, &artifact_id),
        ingest,
    )
    .await
    .expect("range report replays");
    assert!(replay.event.is_none());
    assert_eq!(
        ReviewLedgerRepo::list_review_finding_locations(&w.db, &p1.id)
            .await
            .expect("locations"),
        vec![location]
    );
    Reported {
        report_artifact: artifact_id,
        p0,
        p1,
    }
}

fn waiver_for(
    w: &World,
    finding: &ReviewFinding,
    actor_id: &str,
) -> (ReviewHumanDecision, ReviewFindingResolution) {
    let now = now_rfc3339();
    let proposal_id = new_uuid_v4();
    let decision_id = new_uuid_v4();
    let actor = ActorRef::Human(actor_id.to_owned());
    (
        ReviewHumanDecision {
            proposal: CreateProposal {
                id: proposal_id.clone(),
                task_id: w.task.clone(),
                proposer: actor.clone(),
                target: ProposalTarget {
                    kind: ProposalTargetKind::ReviewFinding,
                    id: finding.id.clone(),
                },
                action: "waive_review_finding".to_owned(),
                reason: "accepted".to_owned(),
                target_version: None,
                target_digest: Some(finding.digest.clone()),
                required_policy_ref: None,
                required_policy_version: None,
                required_policy_digest: None,
                supersedes_proposal_id: None,
                artifact_ids: Vec::new(),
                created_at: now.clone(),
            },
            decision: CreateDecision {
                id: decision_id.clone(),
                task_id: w.task.clone(),
                proposal_id,
                proposal_version: 1,
                outcome: DecisionOutcome::Approve,
                rationale: "accepted".to_owned(),
                policy_ref: None,
                policy_version: None,
                policy_digest: None,
                actors: vec![actor.clone()],
                created_at: now.clone(),
            },
        },
        ReviewFindingResolution {
            id: new_uuid_v4(),
            finding_id: finding.id.clone(),
            task_id: w.task.clone(),
            repo_id: w.repo.clone(),
            outcome: ReviewResolutionOutcome::Waived,
            anchor_commit: finding.anchor_commit.clone(),
            report_artifact_id: None,
            decision_id: Some(decision_id),
            waiver_reference: Some("RISK-1".to_owned()),
            evidence: "accepted".to_owned(),
            actor,
            created_at: now,
        },
    )
}

fn waiver(w: &World, finding: &ReviewFinding) -> (ReviewHumanDecision, ReviewFindingResolution) {
    waiver_for(w, finding, &w.owner)
}

#[tokio::test]
async fn review_range_migration_from_v183_preserves_gate_triage_and_coordination() {
    let migrations = tempfile::tempdir().expect("V183 migration directory");
    copy_migrations_through(183, migrations.path());
    let pool = create_sqlite_pool("sqlite::memory:").await.expect("pool");
    run_migrations_from(&pool, migrations.path())
        .await
        .expect("migrations through V183");
    let db = SqliteDb::new(pool.clone());
    let project = seed_project(&db, "V183 history", None).await;
    let repo = multirepo_seed_repo(&db, &project, "history-primary").await;
    let task = multirepo_seed_task(
        &db,
        &project,
        &repo,
        vec![TaskRepositoryWrite {
            repo_id: repo.clone(),
            role: TaskRepositoryRole::Primary,
        }],
    )
    .await;
    ensure_task_role(&db, &task, "implementer").await;
    let role: String = sqlx::query_scalar("SELECT id FROM task_role WHERE task_id = ?")
        .bind(&task)
        .fetch_one(&pool)
        .await
        .expect("role");
    drop_triggers(
        &pool,
        "execution",
        &["work_unit_review_independent_execution"],
    )
    .await;
    for table in [
        "artifact",
        "artifact_execution_producer",
        "task_review_triage",
        "task_coordination_request",
        "gate_policy_revision",
        "gate_evaluation",
    ] {
        drop_triggers(&pool, table, &[]).await;
    }
    let now = now_rfc3339();
    let d = digest('a');
    ok(
        &pool,
        "INSERT INTO execution (id, task_id, role, status, created_at, updated_at)
         VALUES ('execution-1', ?, 'implementer', 'completed', ?, ?)",
        &[&task, &now, &now],
    )
    .await;
    ok(
        &pool,
        "INSERT INTO artifact (id, task_id, kind, storage_kind, content, metadata_json, digest, created_at)
         VALUES ('artifact-1', ?, 'plan', 'inline', '{}', '{}', ?, ?)",
        &[&task, &d, &now],
    )
    .await;
    ok(
        &pool,
        "INSERT INTO artifact_execution_producer (artifact_id, execution_id, task_id)
         VALUES ('artifact-1', 'execution-1', ?)",
        &[&task],
    )
    .await;
    ok(
        &pool,
        "INSERT INTO task_review_triage (
            review_report_artifact_id, task_id, report_digest, execution_id,
            authorization_version, disposition, rationale, instructions, decision_digest,
            review_work_unit_id, created_at
         ) VALUES ('artifact-1', ?, ?, 'execution-1', 3, 'human', 'why', 'how', ?, NULL, ?)",
        &[&task, &d, &d, &now],
    )
    .await;
    ok(
        &pool,
        "INSERT INTO task_coordination_request (
            id, task_id, authorization_version, mode, brief_json, objective_digest,
            request_digest, idempotency_key, state, created_at, updated_at
         ) VALUES ('request-1', ?, 1, 'proposal', '{}', ?, ?, 'key-1', 'requested', ?, ?)",
        &[&task, &d, &d, &now, &now],
    )
    .await;
    ok(
        &pool,
        "INSERT INTO gate (id, task_id, gate_kind, scope_kind, scope_id, created_at)
         VALUES ('gate-1', ?, 'delivery_acceptance', 'task', ?, ?)",
        &[&task, &task, &now],
    )
    .await;
    ok(
        &pool,
        "INSERT INTO gate_policy_revision (
            gate_id, revision, schema_version, policy_json, policy_digest, created_at
         ) VALUES ('gate-1', 1, 1, '{}', ?, ?)",
        &[&d, &now],
    )
    .await;
    ok(
        &pool,
        "INSERT INTO gate_evaluation (
            id, gate_id, task_id, policy_revision, outcome, input_digest, result_json, evaluated_at
         ) VALUES ('evaluation-1', 'gate-1', ?, 1, 'satisfied', ?, '{}', ?)",
        &[&task, &d, &now],
    )
    .await;
    ok(
        &pool,
        "INSERT INTO gate_evaluation_input (
            evaluation_id, task_id, ordinal, input_kind, input_id, input_version,
            input_digest, producer_ref, subject_json, status
         ) VALUES ('evaluation-1', ?, 0, 'task_role_snapshot', ?, 1, ?, NULL, '{}', 'current')",
        &[&task, &role, &d],
    )
    .await;

    run_migrations(&pool).await.expect("V184 and V185 apply");

    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM _migration WHERE version IN (184, 185)"
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM task_review_triage
             WHERE review_report_artifact_id = 'artifact-1' AND disposition = 'human'
               AND authorization_version = 3 AND instructions = 'how'",
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM gate_evaluation_input
             WHERE evaluation_id = 'evaluation-1' AND input_kind = 'task_role_snapshot'",
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM task_coordination_request WHERE id = 'request-1'"
        )
        .await,
        1
    );
    assert_eq!(
        count(&pool, "SELECT COUNT(*) FROM task_review_policy_revision").await,
        0,
        "no policy is backfilled"
    );
    for name in [
        "idx_gate_evaluation_input_ref",
        "idx_review_checkpoint_active",
        "idx_task_review_policy_current",
        "gate_evaluation_input_same_task_insert",
        "gate_evaluation_input_immutable_update",
        "gate_evaluation_input_immutable_delete",
        "gate_evaluation_input_review_line_guard",
        "gate_evaluation_stale_input",
        "task_review_coordination_source_current",
        "task_review_triage_immutable",
        "task_review_triage_immutable_delete",
        "task_review_triage_current_request_guard",
        "review_coverage_push_update_guard",
    ] {
        let found: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name = ?")
            .bind(name)
            .fetch_one(&pool)
            .await
            .expect("schema lookup");
        assert_eq!(found, 1, "missing {name}");
    }
    assert_rejected(
        execute(&pool, "UPDATE task_review_triage SET rationale = 'x'", &[]).await,
        "Review triage is immutable",
    );
    assert_rejected(
        execute(&pool, "UPDATE gate_evaluation_input SET status = 'x'", &[]).await,
        "Gate evaluation inputs are immutable",
    );
    // Views over rebuilt tables remain queryable.
    count(&pool, "SELECT COUNT(*) FROM gate_evaluation_currentness").await;
    count(
        &pool,
        "SELECT COUNT(*) FROM task_review_coordination_request_current",
    )
    .await;
    assert!(sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .expect("foreign key check")
        .is_empty());
}

#[tokio::test]
async fn review_range_policy_writes_are_versioned_authorized_and_copied() {
    let w = world().await;
    let first = ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(&w, None, 'a'))
        .await
        .expect("first revision");
    assert_eq!(first.revision, 1);
    assert_eq!(coverage_revision(&w).await, 1);
    let stale = ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(&w, None, 'b'))
        .await
        .expect_err("stale expected revision");
    assert!(matches!(stale, DbError::VersionConflict));
    let second = ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(&w, Some(1), 'b'))
        .await
        .expect("second revision");
    assert_eq!(second.revision, 2);
    assert_eq!(coverage_revision(&w).await, 2);
    let stranger = seed_user(&w.db).await;
    let mut unauthorized = policy_write(&w, Some(2), 'c');
    unauthorized.created_by_user_id = stranger;
    let unauthorized = ReviewPolicyRepo::write_task_review_policy(&w.db, unauthorized)
        .await
        .expect_err("non-admin cannot write a policy");
    assert!(matches!(unauthorized, DbError::ProjectAdminRequired));
    assert_rejected(
        execute(
            w.db.pool(),
            "UPDATE task_review_policy_revision SET digest = digest WHERE state = 'current'",
            &[],
        )
        .await,
        "immutable except supersession",
    );
    assert_rejected(
        execute(w.db.pool(), "DELETE FROM task_review_policy_revision", &[]).await,
        "preserved outside Project teardown",
    );
    assert_rejected(
        execute(
            w.db.pool(),
            "UPDATE task_review_coverage_state SET revision = revision + 2",
            &[],
        )
        .await,
        "advances exactly once",
    );

    ReviewPolicyRepo::write_project_review_policy(
        &w.db,
        WriteProjectReviewPolicy {
            project_id: w.project.clone(),
            expected_version: None,
            policy: Some((policy_document(), digest('d'))),
            updated_by_user_id: w.owner.clone(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("Project default");
    let task = multirepo_seed_task(
        &w.db,
        &w.project,
        &w.repo,
        vec![TaskRepositoryWrite {
            repo_id: w.repo.clone(),
            role: TaskRepositoryRole::Primary,
        }],
    )
    .await;
    let copied = ReviewPolicyRepo::get_current_task_review_policy(&w.db, &task)
        .await
        .expect("copied policy lookup")
        .expect("default is copied at creation");
    assert_eq!(copied.source, ReviewPolicySource::ProjectDefault);
    assert_eq!(copied.digest, digest('d'));
}

#[tokio::test]
async fn review_range_new_repository_task_gets_builtin_default_with_canonical_digest() {
    let db = sqlite_db().await;
    let owner = seed_user(&db).await;
    let project = seed_project(&db, "Automatic review default", Some(owner.clone())).await;
    let repo = multirepo_seed_repo(&db, &project, "automatic-review").await;
    let task = multirepo_seed_task(
        &db,
        &project,
        &repo,
        vec![TaskRepositoryWrite {
            repo_id: repo.clone(),
            role: TaskRepositoryRole::Primary,
        }],
    )
    .await;

    let expected = policy_document();
    let expected_digest = canonical_policy_digest(&expected);
    let copied = ReviewPolicyRepo::get_current_task_review_policy(&db, &task)
        .await
        .expect("Task policy lookup")
        .expect("new repository Task receives the built-in default");
    assert_eq!(copied.revision, 1);
    assert_eq!(copied.source, ReviewPolicySource::ProjectDefault);
    assert_eq!(copied.policy, expected);
    assert_eq!(copied.digest, expected_digest);
    assert_eq!(copied.created_by_user_id, owner);

    assert!(
        ReviewPolicyRepo::get_project_review_policy(&db, &project)
            .await
            .expect("Project policy lookup")
            .is_none(),
        "the built-in fallback is Task-local and never mutates Project policy"
    );
    let coverage_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM task_review_coverage_state WHERE task_id = ? AND repo_id = ?",
    )
    .bind(&task)
    .bind(&repo)
    .fetch_one(db.pool())
    .await
    .expect("coverage state count");
    assert_eq!(
        coverage_rows, 1,
        "policy insertion initializes the current repository-set revision"
    );

    let (actor_type, actor_id, payload_json): (String, Option<String>, String) = sqlx::query_as(
        "SELECT actor_type, actor_id, payload_json FROM domain_event
         WHERE event_type = 'task.review_policy_updated' AND entity_id = ?",
    )
    .bind(&task)
    .fetch_one(db.pool())
    .await
    .expect("review policy event");
    assert_eq!(actor_type, "system");
    assert_eq!(actor_id, None);
    let payload: serde_json::Value =
        serde_json::from_str(&payload_json).expect("review policy event payload");
    assert_eq!(payload["policy_origin"], "forge_default");
}

#[tokio::test]
async fn review_range_builtin_default_follows_saved_roles_for_future_tasks_only() {
    let db = sqlite_db().await;
    let owner = seed_user(&db).await;
    let project = seed_project(&db, "Review role default", Some(owner)).await;
    let repo = multirepo_seed_repo(&db, &project, "review-role").await;

    let first = seed_new_repository_task(&db, &project, &repo).await;
    let first_policy = ReviewPolicyRepo::get_current_task_review_policy(&db, &first)
        .await
        .expect("first Task policy lookup")
        .expect("built-in default");
    assert_eq!(first_policy.policy.reviewer_role, "reviewer");

    add_formal_review_default(&db, &project, "code_reviewer").await;
    let second = seed_new_repository_task(&db, &project, &repo).await;
    let second_policy = ReviewPolicyRepo::get_current_task_review_policy(&db, &second)
        .await
        .expect("second Task policy lookup")
        .expect("built-in default");
    assert_eq!(second_policy.policy.reviewer_role, "code_reviewer");

    add_formal_review_default(&db, &project, "alpha_reviewer").await;
    let third = seed_new_repository_task(&db, &project, &repo).await;
    let third_policy = ReviewPolicyRepo::get_current_task_review_policy(&db, &third)
        .await
        .expect("third Task policy lookup")
        .expect("built-in default");
    assert_eq!(
        third_policy.policy.reviewer_role, "alpha_reviewer",
        "without a literal reviewer the first canonical formal-review Role wins"
    );

    add_formal_review_default(&db, &project, "reviewer").await;
    let fourth = seed_new_repository_task(&db, &project, &repo).await;
    let fourth_policy = ReviewPolicyRepo::get_current_task_review_policy(&db, &fourth)
        .await
        .expect("fourth Task policy lookup")
        .expect("built-in default");
    assert_eq!(
        fourth_policy.policy.reviewer_role, "reviewer",
        "a formal_review-capable reviewer Role is always preferred"
    );

    let first_again = ReviewPolicyRepo::get_current_task_review_policy(&db, &first)
        .await
        .expect("first Task policy lookup after team changes")
        .expect("first Task keeps its derived policy");
    assert_eq!(first_again.policy, first_policy.policy);
    assert_eq!(first_again.digest, first_policy.digest);
    let second_again = ReviewPolicyRepo::get_current_task_review_policy(&db, &second)
        .await
        .expect("second Task policy lookup after team changes")
        .expect("second Task keeps its derived policy");
    assert_eq!(second_again.policy.reviewer_role, "code_reviewer");
    assert!(
        ReviewPolicyRepo::get_project_review_policy(&db, &project)
            .await
            .expect("Project policy lookup")
            .is_none(),
        "deriving Task policies never writes the Project policy row"
    );
}

#[tokio::test]
async fn review_range_repository_less_and_existing_tasks_get_no_automatic_policy() {
    let db = sqlite_db().await;
    let owner = seed_user(&db).await;
    let project = seed_project(&db, "No automatic review", Some(owner)).await;
    let repo = multirepo_seed_repo(&db, &project, "no-automatic-review").await;
    let now = now_rfc3339();
    let repo_less_task = new_uuid_v4();
    TaskRepo::create(
        &db,
        CreateTask {
            id: repo_less_task.clone(),
            project_id: project.clone(),
            repo_id: None,
            repositories: Vec::new(),
            parent_task_id: None,
            title: "Repository-less Task".to_owned(),
            description: None,
            lifecycle_state: TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("repository-less Task creates");
    assert!(
        ReviewPolicyRepo::get_project_review_policy(&db, &project)
            .await
            .expect("Project policy lookup")
            .is_none(),
        "a repository-less Task does not materialize a Project default"
    );
    assert!(
        ReviewPolicyRepo::get_current_task_review_policy(&db, &repo_less_task)
            .await
            .expect("Task policy lookup")
            .is_none()
    );

    let existing = seed_existing_repository_task(&db, &project, &repo).await;
    assert!(
        ReviewPolicyRepo::get_project_review_policy(&db, &project)
            .await
            .expect("Project policy lookup")
            .is_none(),
        "an existing Task is never a reason to create a default"
    );
    assert!(
        ReviewPolicyRepo::get_current_task_review_policy(&db, &existing)
            .await
            .expect("existing Task policy lookup")
            .is_none()
    );

    let new_task = multirepo_seed_task(
        &db,
        &project,
        &repo,
        vec![TaskRepositoryWrite {
            repo_id: repo.clone(),
            role: TaskRepositoryRole::Primary,
        }],
    )
    .await;
    assert!(
        ReviewPolicyRepo::get_current_task_review_policy(&db, &new_task)
            .await
            .expect("new Task policy lookup")
            .is_some(),
        "a new repository Task derives the default"
    );
    for task in [&repo_less_task, &existing] {
        assert!(
            ReviewPolicyRepo::get_current_task_review_policy(&db, task)
                .await
                .expect("historical Task policy lookup")
                .is_none(),
            "existing Tasks are not retrofitted"
        );
    }
    assert!(
        ReviewPolicyRepo::get_project_review_policy(&db, &project)
            .await
            .expect("Project policy lookup after derivation")
            .is_none(),
        "deriving a Task policy does not create a Project policy row"
    );
}

#[tokio::test]
async fn review_range_explicit_project_default_wins_and_null_reset_falls_back() {
    let db = sqlite_db().await;
    let owner = seed_user(&db).await;
    let project = seed_project(&db, "Explicit review default", Some(owner.clone())).await;
    let repo = multirepo_seed_repo(&db, &project, "explicit-review").await;
    let explicit = {
        let mut policy = policy_document();
        policy.risk_class = ReviewRiskClass::R2;
        policy.reviewer_role = "security_reviewer".to_owned();
        policy.size_threshold.changed_lines = 1200;
        policy
    };
    let explicit_digest = canonical_policy_digest(&explicit);
    ReviewPolicyRepo::write_project_review_policy(
        &db,
        WriteProjectReviewPolicy {
            project_id: project.clone(),
            expected_version: None,
            policy: Some((explicit.clone(), explicit_digest.clone())),
            updated_by_user_id: owner.clone(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("explicit Project default");
    let first = multirepo_seed_task(
        &db,
        &project,
        &repo,
        vec![TaskRepositoryWrite {
            repo_id: repo.clone(),
            role: TaskRepositoryRole::Primary,
        }],
    )
    .await;
    let copied = ReviewPolicyRepo::get_current_task_review_policy(&db, &first)
        .await
        .expect("first Task policy lookup")
        .expect("explicit default is copied");
    assert_eq!(copied.policy, explicit);
    assert_eq!(copied.digest, explicit_digest);
    assert_eq!(
        ReviewPolicyRepo::get_project_review_policy(&db, &project)
            .await
            .expect("Project policy lookup")
            .expect("Project policy exists")
            .version,
        1,
        "an explicit default is not replaced by the built-in policy"
    );

    let reset = ReviewPolicyRepo::write_project_review_policy(
        &db,
        WriteProjectReviewPolicy {
            project_id: project.clone(),
            expected_version: Some(1),
            policy: None,
            updated_by_user_id: owner.clone(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("explicit default resets to a tombstone");
    assert_eq!(reset.version, 2);
    assert_eq!(reset.policy, None);
    assert_eq!(reset.digest, None);

    let second = multirepo_seed_task(
        &db,
        &project,
        &repo,
        vec![TaskRepositoryWrite {
            repo_id: repo.clone(),
            role: TaskRepositoryRole::Primary,
        }],
    )
    .await;
    let fallback = ReviewPolicyRepo::get_current_task_review_policy(&db, &second)
        .await
        .expect("second Task policy lookup")
        .expect("null reset derives the built-in default for the new Task");
    let builtin = policy_document();
    assert_eq!(fallback.policy, builtin);
    assert_eq!(fallback.digest, canonical_policy_digest(&builtin));
    let project_policy = ReviewPolicyRepo::get_project_review_policy(&db, &project)
        .await
        .expect("Project policy lookup after fallback")
        .expect("the explicit tombstone remains");
    assert_eq!(project_policy.version, 2);
    assert_eq!(project_policy.policy, None);
    assert_eq!(project_policy.digest, None);
    assert_eq!(project_policy.updated_by_user_id, owner);

    let first_again = ReviewPolicyRepo::get_current_task_review_policy(&db, &first)
        .await
        .expect("first Task policy lookup after reset")
        .expect("first Task keeps its copied policy");
    assert_eq!(first_again.policy, explicit);
    assert_eq!(first_again.digest, explicit_digest);
}

#[tokio::test]
async fn review_range_project_policy_and_versioned_fields_update_atomically() {
    let w = world().await;
    let before = ProjectRepo::get_by_id(&w.db, &w.project)
        .await
        .expect("Project lookup")
        .expect("Project exists");
    let stale_policy_update = WriteProjectReviewPolicy {
        project_id: w.project.clone(),
        expected_version: Some(1),
        policy: Some((policy_document(), digest('a'))),
        updated_by_user_id: w.owner.clone(),
        updated_at: now_rfc3339(),
    };
    let error = ProjectRepo::update_at_version_with_review_policy(
        &w.db,
        UpdateProject {
            id: w.project.clone(),
            name: Some("must roll back".to_owned()),
            settings: None,
            primary_repo_id: None,
            paused_at: None,
            updated_at: now_rfc3339(),
        },
        before.version,
        None,
        Some(&w.owner),
        Some(stale_policy_update),
    )
    .await
    .expect_err("a stale policy write rolls back the Project update");
    assert!(matches!(error, DbError::VersionConflict));

    let unchanged = ProjectRepo::get_by_id(&w.db, &w.project)
        .await
        .expect("Project lookup after rollback")
        .expect("Project exists");
    assert_eq!(unchanged.name, before.name);
    assert_eq!(unchanged.version, before.version);
    assert!(
        ReviewPolicyRepo::get_project_review_policy(&w.db, &w.project)
            .await
            .expect("policy lookup")
            .is_none()
    );

    let updated = ProjectRepo::update_at_version_with_review_policy(
        &w.db,
        UpdateProject {
            id: w.project.clone(),
            name: Some("Project and policy committed".to_owned()),
            settings: None,
            primary_repo_id: None,
            paused_at: None,
            updated_at: now_rfc3339(),
        },
        before.version,
        None,
        Some(&w.owner),
        Some(WriteProjectReviewPolicy {
            project_id: w.project.clone(),
            expected_version: None,
            policy: Some((policy_document(), digest('b'))),
            updated_by_user_id: w.owner.clone(),
            updated_at: now_rfc3339(),
        }),
    )
    .await
    .expect("Project fields and review policy commit together");
    assert_eq!(updated.name, "Project and policy committed");
    assert_eq!(updated.version, before.version + 1);
    let policy = ReviewPolicyRepo::get_project_review_policy(&w.db, &w.project)
        .await
        .expect("policy lookup after commit")
        .expect("Project review policy exists");
    assert_eq!(policy.version, 1);
    assert_eq!(policy.digest, Some(digest('b')));
}

#[tokio::test]
async fn review_range_task_policy_rejects_a_changed_active_gate_set() {
    let w = world().await;
    let gate_id = new_uuid_v4();
    let now = now_rfc3339();
    ok(
        w.db.pool(),
        "INSERT INTO gate (id, task_id, gate_kind, scope_kind, scope_id, created_at)
         VALUES (?, ?, 'merge_readiness', 'task', ?, ?)",
        &[&gate_id, &w.task, &w.task, &now],
    )
    .await;
    ok(
        w.db.pool(),
        "INSERT INTO gate_policy_revision (
             gate_id, revision, schema_version, policy_json, policy_digest, created_at
         ) VALUES (?, 1, 1, '{\"schema_version\":1}', ?, ?)",
        &[&gate_id, &digest('c'), &now],
    )
    .await;
    ok(
        w.db.pool(),
        "UPDATE gate SET active_policy_revision = 1 WHERE id = ?",
        &[&gate_id],
    )
    .await;

    let error = ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(&w, None, 'd'))
        .await
        .expect_err("the active Gate appeared after policy preparation");
    assert!(matches!(error, DbError::VersionConflict));
    assert!(
        ReviewPolicyRepo::get_current_task_review_policy(&w.db, &w.task)
            .await
            .expect("policy lookup")
            .is_none()
    );
    let revision_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM gate_policy_revision WHERE gate_id = ?")
            .bind(&gate_id)
            .fetch_one(w.db.pool())
            .await
            .expect("Gate revision count");
    assert_eq!(
        revision_count, 1,
        "the stale policy write does not revise the newly active Gate"
    );
}

#[tokio::test]
async fn review_range_initial_base_writer_pins_once_and_replays_exactly() {
    let w = world().await;
    ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(&w, None, 'a'))
        .await
        .expect("policy");
    let initial_revision = coverage_revision(&w).await;
    let base = crate::TaskReviewBase {
        task_id: w.task.clone(),
        repo_id: w.repo.clone(),
        revision: 1,
        base_commit: "base-sha".to_owned(),
        base_tree: "base-tree".to_owned(),
        source: ReviewBaseSource::WorkspacePrepare,
        decision_id: None,
        pinned_at: now_rfc3339(),
    };
    let pinned = ReviewLedgerRepo::pin_review_base(&w.db, base.clone(), Vec::new())
        .await
        .expect("initial base pins");
    assert_eq!(pinned, base);
    assert_eq!(coverage_revision(&w).await, initial_revision + 1);
    assert_eq!(
        ReviewLedgerRepo::pin_review_base(&w.db, base.clone(), Vec::new())
            .await
            .expect("exact retry replays"),
        base
    );
    assert_eq!(coverage_revision(&w).await, initial_revision + 1);

    let mut conflicting = base.clone();
    conflicting.base_commit = "different-base".to_owned();
    let conflict = ReviewLedgerRepo::pin_review_base(&w.db, conflicting, Vec::new())
        .await
        .expect_err("a repository's first base is immutable");
    assert!(matches!(conflict, DbError::VersionConflict));

    let outside_repo = multirepo_seed_repo(&w.db, &w.project, "review-outside-task").await;
    let outside_task_repo = crate::TaskReviewBase {
        repo_id: outside_repo,
        ..base
    };
    let outside = ReviewLedgerRepo::pin_review_base(&w.db, outside_task_repo, Vec::new())
        .await
        .expect_err("a base cannot pin a repository outside the current Task set");
    assert!(matches!(
        outside,
        DbError::Check(message)
            if message == "Review base must be sequential, writable and Human-authorized after revision 1"
    ));
}

#[tokio::test]
async fn review_range_checkpoints_are_single_active_immutable_and_exclusive() {
    let w = world().await;
    let active = activated(&w).await;
    assert_eq!(active.checkpoint.state, ReviewCheckpointState::Pending);

    let next = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
        &w.db,
        queued(&w, "next-sha", ReviewCheckpointReason::Delta),
    )
    .await
    .expect("queued behind the active checkpoint");
    let merged = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
        &w.db,
        queued(&w, "next-sha", ReviewCheckpointReason::Requested),
    )
    .await
    .expect("same head accumulates reasons");
    assert_eq!(merged.id, next.id);
    assert_eq!(
        merged.reasons,
        vec![
            ReviewCheckpointReason::Delta,
            ReviewCheckpointReason::Requested
        ]
    );
    let producer_execution = active.producer_execution.clone();
    let head = integrate(&w, &producer_execution, "next-sha").await;
    let mut second_range = activation(&w, &merged, &head, &[]).await;
    second_range.range.base_commit = "head-sha".to_owned();
    second_range.range.range_digest = digest('5');
    let conflict = ReviewCheckpointRepo::activate_review_checkpoint(&w.db, second_range)
        .await
        .expect_err("only one active checkpoint per repository");
    assert!(matches!(conflict, DbError::IdempotencyConflict));
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_range").await,
        1,
        "a failed activation writes nothing"
    );

    for (sql, message) in [
        (
            "UPDATE review_range SET head_tree = 'x'",
            "review_range is immutable",
        ),
        (
            "UPDATE review_range_contributor SET actor_id = 'x'",
            "review_range_contributor is immutable",
        ),
        (
            "UPDATE work_unit_review_range SET input_findings_digest = input_findings_digest",
            "work_unit_review_range is immutable",
        ),
        (
            "DELETE FROM review_checkpoint",
            "preserved outside Project teardown",
        ),
        (
            "UPDATE review_checkpoint SET state = 'queued', version = version + 1
             WHERE state = 'pending'",
            "transition or identity is invalid",
        ),
    ] {
        assert_rejected(execute(w.db.pool(), sql, &[]).await, message);
    }

    drop_triggers(
        w.db.pool(),
        "work_unit_review_subject",
        &["work_unit_review_subject_excludes_range_insert"],
    )
    .await;
    assert_rejected(
        execute(
            w.db.pool(),
            "INSERT INTO work_unit_review_subject (
                review_work_unit_id, task_id, reviewed_work_unit_id, created_at
             ) VALUES (?, ?, ?, ?)",
            &[
                &active.review_unit,
                &w.task,
                &w.producer_unit,
                &now_rfc3339(),
            ],
        )
        .await,
        "either a result or a commit range",
    );
    // A range must end at an exact successful integration.
    assert_rejected(
        execute(
            w.db.pool(),
            "INSERT INTO review_range
             SELECT 'bad-range', task_id, repo_id, repository_set_revision, base_commit,
                    'unintegrated', base_tree, head_tree, range_digest,
                    integration_workspace_id, ?, created_at
             FROM review_range",
            &[&active.integration],
        )
        .await,
        "exact successful integration",
    );
}

async fn reviewer_admission(
    w: &World,
    active: &Activated,
) -> (CreateWorkUnitExecution, CreateDomainEvent) {
    drop_triggers(w.db.pool(), "work_unit", &[]).await;
    ok(
        w.db.pool(),
        "UPDATE work_unit
         SET assigned_actor_kind = 'agent', assigned_actor_id = ?, version = version + 1
         WHERE id = ?",
        &[&w.reviewer, &active.review_unit],
    )
    .await;
    let execution_id = new_uuid_v4();
    let now = now_rfc3339();
    (
        CreateWorkUnitExecution {
            execution: CreateExecution {
                id: execution_id.clone(),
                task_id: w.task.clone(),
                agent_id: Some(w.reviewer.clone()),
                actor_ref: Some(ActorRef::Agent(w.reviewer.clone())),
                role: "reviewer".to_owned(),
                status: ExecutionStatus::Running,
                stop_reason: None,
                stopped_by: None,
                resume_policy: None,
                stopped_at: None,
                parent_execution_id: None,
                harness_session_id: None,
                agent_message_id: None,
                last_activity_at: Some(now.clone()),
                summary: None,
                logs_path: None,
                before_sha: None,
                after_sha: None,
                error: None,
                executor_config_snapshot_json: Some(
                    authorized_agent_execution_snapshot(&w.db, &w.reviewer).await,
                ),
                workspace_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            work_unit_id: active.review_unit.clone(),
            work_unit_version: 2,
            workspace_leases: Vec::new(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.started".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: execution_id,
            actor_type: "agent".to_owned(),
            actor_id: Some(w.reviewer.clone()),
            scope_type: "task".to_owned(),
            scope_id: w.task.clone(),
            correlation_id: w.task.clone(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now,
        },
    )
}

/// One running batch with an exact current grant for `coordinator`.
async fn seed_running_batch(w: &World, coordinator_role: &str, coordinator: &str) {
    let pool = w.db.pool();
    // The fixture already created integrated work, so seed the prior grant
    // directly. Keep the actual execution and range admission guards enabled.
    ok(
        pool,
        "DROP TRIGGER project_plan_batch_coordination_authorization_scope_guard",
        &[],
    )
    .await;
    ok(
        pool,
        "UPDATE task_coordination SET mode='prepare_and_execute', authorization_version=2,
             coordinator_task_role_id=?, coordinator_actor_kind='agent', coordinator_actor_id=?,
             team_generation=1, team_stale=0, requested_by=? WHERE task_id=?",
        &[coordinator_role, coordinator, &w.owner, &w.task],
    )
    .await;
    ok(
        pool,
        "INSERT INTO project_plan_batch
             (id, project_id, graph_version, state, preparation_complete, max_parallel_tasks,
              authorized_by, idempotency_key, created_at, updated_at)
         SELECT 'batch', project_id, version, 'running', 1, 1, ?, 'key', updated_at, updated_at
         FROM project_plan WHERE project_id=?",
        &[&w.owner, &w.project],
    )
    .await;
    ok(
        pool,
        "INSERT INTO project_plan_batch_task
             (batch_id, task_id, state, authorization_baseline_json,
              coordination_snapshot_json, coordination_snapshot_digest)
         SELECT 'batch', t.id, 'started', '{}',
            json_object('task_title', t.title, 'task_description', t.description,
                'task_repo_id', t.repo_id, 'task_parent_task_id', t.parent_task_id,
                'authorization_version', 2, 'team_generation', 1, 'team_digest', c.team_digest,
                'envelope_digest', c.envelope_digest, 'role_id', c.coordinator_task_role_id,
                'actor_kind', c.coordinator_actor_kind, 'actor_id', c.coordinator_actor_id),
            c.team_digest
         FROM task t JOIN task_coordination c ON c.task_id=t.id WHERE t.id=?",
        &[&w.task],
    )
    .await;
    ok(
        pool,
        "INSERT INTO project_plan_batch_coordination_authorization
            (batch_id, project_id, task_id, authorization_version, authorized_by,
             expected_batch_version, expected_graph_version, task_version, task_objective_digest,
             task_title, task_description, task_repo_id, task_parent_task_id, team_generation,
             team_digest, envelope_digest, unconfigured_default_refresh, mode,
             role_id, actor_kind, actor_id, created_at)
         SELECT 'batch', t.project_id, t.id, 2, c.requested_by, 1, p.version, t.version,
                c.team_digest, t.title, t.description, t.repo_id, t.parent_task_id, 1,
                c.team_digest, c.envelope_digest, 0, c.mode, c.coordinator_task_role_id,
                c.coordinator_actor_kind, c.coordinator_actor_id, c.created_at
         FROM task t JOIN task_coordination c ON c.task_id=t.id
         JOIN project_plan p ON p.project_id=t.project_id WHERE t.id=?",
        &[&w.task],
    )
    .await;
}

#[tokio::test]
async fn review_range_batch_binds_all_producers_or_rolls_back_before_provider_start() {
    let mut guards = EXECUTION_GUARDS.to_vec();
    guards.extend([
        "project_task_execution_dependency_guard",
        "project_plan_batch_execution_attach",
    ]);
    let w = world_keeping(&guards).await;
    let active = activated(&w).await;
    let pool = w.db.pool();
    let (input, event) = reviewer_admission(&w, &active).await;

    seed_running_batch(&w, &w.reviewer_role, &w.producer).await;
    // No origin and then a mixed range with just the head linked both fail.
    for head_linked in [false, true] {
        if head_linked {
            ok(
                pool,
                "INSERT INTO project_plan_batch_execution VALUES (?, 'batch', ?, 2)",
                &[&active.producer_execution, &w.task],
            )
            .await;
        }
        let result =
            WorkUnitExecutionRepo::create_for_work_unit(&w.db, input.clone(), event.clone()).await;
        assert!(matches!(result, Err(DbError::ProjectPlanBatchInactive)));
        assert_eq!(
            count(pool, "SELECT COUNT(*) FROM execution WHERE role='reviewer'").await,
            0
        );
        assert_eq!(
            count(
                pool,
                "SELECT COUNT(*) FROM review_checkpoint WHERE state='pending'"
            )
            .await,
            1
        );
    }
    ok(
        pool,
        "INSERT INTO project_plan_batch_execution
         SELECT execution_id, 'batch', task_id, 2 FROM review_range_contributor
         WHERE range_id=? AND execution_id<>?",
        &[&active.range.id, &active.producer_execution],
    )
    .await;
    let write = WorkUnitExecutionRepo::create_for_work_unit(&w.db, input, event)
        .await
        .expect("exact batch review admitted");
    let origin: (String, String, i64) = sqlx::query_as(
        "SELECT batch_id, task_id, authorization_version
         FROM project_plan_batch_execution WHERE execution_id=?",
    )
    .bind(&write.record.id)
    .fetch_one(pool)
    .await
    .expect("review has a durable batch link");
    assert_eq!(origin, ("batch".to_owned(), w.task, 2));
}

/// INV-016/018/030/038: an invalid range report is repaired inside a running
/// batch only by its exact coordinator, event and live grant.
#[tokio::test]
async fn review_range_batch_report_repair_admits_and_links_only_its_exact_coordinator() {
    let mut guards = EXECUTION_GUARDS.to_vec();
    guards.extend([
        "project_task_execution_dependency_guard",
        "project_plan_batch_execution_attach",
    ]);
    let w = world_keeping(&guards).await;
    let active = activated(&w).await;
    let pool = w.db.pool();
    let daemon = seed_owned_daemon(&w.db, &w.owner).await;
    let coordinator = seed_daemon_agent(&w.db, "batch coordinator", &w.owner, &daemon).await;
    seed_agent_task_role_member(&w.db, &w.task, "orchestrator", &coordinator).await;
    ok(
        pool,
        "UPDATE task_role_capability_configuration SET configuration_json = ?
         WHERE task_role_id = (SELECT id FROM task_role WHERE task_id = ? AND role = 'orchestrator')",
        &[
            r#"{"schema_version":1,"display_label":null,"capabilities":["orchestration"],"rework":null}"#,
            &w.task,
        ],
    )
    .await;
    let role = TaskRoleRepo::get_by_task_and_role(&w.db, &w.task, "orchestrator")
        .await
        .expect("coordinator role reads")
        .expect("coordinator role exists");
    let (review, started) = reviewer_admission(&w, &active).await;
    seed_running_batch(&w, &role.id, &coordinator).await;
    ok(
        pool,
        "INSERT INTO project_plan_batch_execution
         SELECT execution_id, 'batch', task_id, 2 FROM review_range_contributor WHERE range_id=?",
        &[&active.range.id],
    )
    .await;
    let source = WorkUnitExecutionRepo::create_for_work_unit(&w.db, review, started)
        .await
        .expect("batch review admitted")
        .record
        .id;
    ok(
        pool,
        "UPDATE execution SET status='failed', error=? WHERE id=?",
        &[
            "completed Review Execution result could not be materialized: coordination review.report.invalid_findings: resolutions may only name the frozen input findings",
            &source,
        ],
    )
    .await;
    let rework = |failure: &str| {
        let mut input = event(&w.task, &w.owner, &w.task);
        input.event_type = "task.rework_requested".to_owned();
        input.entity_type = "task".to_owned();
        input.actor_type = "system".to_owned();
        input.actor_id = None;
        input.payload_json = serde_json::json!({ "failure_ref": failure }).to_string();
        input
    };
    let unrelated = DomainEventRepo::append_event(&w.db, rework("another-execution"))
        .await
        .expect("unrelated rework event");
    let request = DomainEventRepo::append_event(&w.db, rework(&source))
        .await
        .expect("repair request event");
    ok(
        pool,
        "INSERT INTO review_report_repair
             (source_execution_id, task_id, work_unit_id, work_unit_version, checkpoint_id,
              range_id, input_findings_digest, authorization_version, team_digest,
              envelope_digest, requested_event_id, state, version, created_at, updated_at)
         SELECT source.id, source.task_id, source.work_unit_id, source.work_unit_version,
                frozen.checkpoint_id, frozen.range_id, frozen.input_findings_digest,
                c.authorization_version, c.team_digest, c.envelope_digest, ?, 'queued', 1,
                source.updated_at, source.updated_at
         FROM execution source
         JOIN work_unit_review_range frozen ON frozen.review_work_unit_id=source.work_unit_id
         JOIN task_coordination c ON c.task_id=source.task_id WHERE source.id=?",
        &[&request.id, &source],
    )
    .await;

    let wake = |source: &DomainEvent, actor: &str| {
        let now = now_rfc3339();
        CreateOrchestratorWake {
            id: new_uuid_v4(),
            event_id: source.id.clone(),
            event_sequence: source.sequence,
            task_id: w.task.clone(),
            task_role_id: role.id.clone(),
            coordination_mode: role.coordination_mode,
            actor_kind: ActorKind::Agent,
            actor_id: actor.to_owned(),
            work_unit_id: None,
            correlation_id: source.correlation_id.clone(),
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 2,
            policy_digest: "digest".to_owned(),
            task_role_version: role.version,
            task_role_policy_json: role.policy_json.clone(),
            coordination_request_id: None,
            available_at: now.clone(),
            created_at: now.clone(),
            updated_at: now,
        }
    };
    let unlinked = || w.db.list_unlinked_batch_report_repair_events(100);
    let state = || w.db.batch_report_repair_state(&request.id);

    assert_eq!(
        state().await.unwrap(),
        Some(BatchReportRepairState::Current)
    );
    assert_eq!(unlinked().await.unwrap(), vec![request.id.clone()]);
    assert_eq!(
        w.db.batch_report_repair_state(&unrelated.id).await.unwrap(),
        None
    );
    for (source, actor) in [(&unrelated, &coordinator), (&request, &w.producer)] {
        assert!(
            !OrchestratorWakeRepo::admit_orchestrator_wake(&w.db, wake(source, actor))
                .await
                .unwrap(),
            "neither a generic event nor another Actor inherits the batch grant"
        );
    }
    for (change, restore, expected) in [
        (
            "UPDATE project_plan_batch SET state='paused' WHERE id='batch'",
            "UPDATE project_plan_batch SET state='running' WHERE id='batch'",
            Some(BatchReportRepairState::Waiting),
        ),
        (
            "UPDATE project_plan_batch SET state='revoked' WHERE id='batch'",
            "UPDATE project_plan_batch SET state='running' WHERE id='batch'",
            Some(BatchReportRepairState::Inactive),
        ),
        // The reviewer WorkUnit moved on, so the frozen request is stale.
        (
            "UPDATE work_unit SET version=version+1 WHERE role='reviewer'",
            "UPDATE work_unit SET version=version-1 WHERE role='reviewer'",
            None,
        ),
    ] {
        ok(pool, change, &[]).await;
        assert_eq!(state().await.unwrap(), expected, "{change}");
        assert!(unlinked().await.unwrap().is_empty(), "{change}");
        assert!(
            !OrchestratorWakeRepo::admit_orchestrator_wake(&w.db, wake(&request, &coordinator))
                .await
                .unwrap(),
            "{change}"
        );
        ok(pool, restore, &[]).await;
    }

    let admitted = wake(&request, &coordinator);
    assert!(
        OrchestratorWakeRepo::admit_orchestrator_wake(&w.db, admitted.clone())
            .await
            .unwrap()
    );
    assert!(
        !OrchestratorWakeRepo::admit_orchestrator_wake(&w.db, wake(&request, &coordinator))
            .await
            .unwrap(),
        "a duplicate delivery reuses the exact wake"
    );
    assert!(unlinked().await.unwrap().is_empty());

    let now = now_rfc3339();
    let lease_owner = "batch-report-repair";
    let claimed = OrchestratorWakeRepo::claim_orchestrator_wake(
        &w.db,
        ClaimOrchestratorWake {
            lease_owner: lease_owner.to_owned(),
            now: now.clone(),
            leased_until: "2099-01-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .expect("wake claims")
    .expect("one wake is pending");
    assert_eq!(claimed.id, admitted.id);
    let attempt = OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        &w.db,
        ReserveOrchestratorWakeExecution {
            wake_id: admitted.id.clone(),
            lease_owner: lease_owner.to_owned(),
            execution_id: new_uuid_v4(),
            now: now.clone(),
        },
    )
    .await
    .expect("attempt reserves");
    let mut execution = reviewer_admission(&w, &active).await.0.execution;
    ok(
        pool,
        "UPDATE work_unit SET version=version-1 WHERE role='reviewer'",
        &[],
    )
    .await;
    execution.id = attempt.execution_id.clone();
    execution.role = "orchestrator".to_owned();
    execution.agent_id = Some(coordinator.clone());
    execution.actor_ref = Some(ActorRef::Agent(coordinator.clone()));
    execution.executor_config_snapshot_json =
        Some(authorized_agent_execution_snapshot(&w.db, &coordinator).await);
    let mut start = event(&w.task, &w.owner, &attempt.execution_id);
    start.event_type = "execution.started".to_owned();
    start.entity_type = "execution".to_owned();
    start.actor_type = "agent".to_owned();
    start.actor_id = Some(coordinator.clone());
    let turns =
        "SELECT turn_count FROM task_coordination WHERE coordinator_task_role_id IS NOT NULL";
    let turns_before = count(pool, turns).await;

    // Revocation wins between reservation and admission.
    ok(pool, "UPDATE project_plan_batch SET state='revoked'", &[]).await;
    assert!(ExecutionRepo::create_orchestrator_execution(
        &w.db,
        execution.clone(),
        &admitted.id,
        attempt.attempt_number,
        lease_owner,
        start.clone(),
    )
    .await
    .is_err());
    assert_eq!(
        count(
            pool,
            "SELECT COUNT(*) FROM execution WHERE role='orchestrator'"
        )
        .await,
        0
    );
    assert_eq!(count(pool, turns).await, turns_before);

    ok(pool, "UPDATE project_plan_batch SET state='running'", &[]).await;
    let (created, _) = ExecutionRepo::create_orchestrator_execution(
        &w.db,
        execution,
        &admitted.id,
        attempt.attempt_number,
        lease_owner,
        start,
    )
    .await
    .expect("the live exact grant admits its coordinator");
    let link: (String, String, i64) = sqlx::query_as(
        "SELECT batch_id, task_id, authorization_version
         FROM project_plan_batch_execution WHERE execution_id=?",
    )
    .bind(&created.id)
    .fetch_one(pool)
    .await
    .expect("coordinator has a durable batch link before Provider Start");
    assert_eq!(link, ("batch".to_owned(), w.task.clone(), 2));
    assert_eq!(count(pool, turns).await, turns_before + 1);
}

#[tokio::test]
async fn review_range_checkpoint_moves_in_review_atomically_with_reviewer_admission() {
    let w = world().await;
    let active = activated(&w).await;
    let (input, event) = reviewer_admission(&w, &active).await;
    let write = WorkUnitExecutionRepo::create_for_work_unit(&w.db, input, event)
        .await
        .expect("reviewer admission and checkpoint transition commit together");
    assert_eq!(
        write.record.work_unit_id.as_deref(),
        Some(active.review_unit.as_str())
    );
    let checkpoint = ReviewCheckpointRepo::get_review_checkpoint(&w.db, &active.checkpoint.id)
        .await
        .expect("checkpoint lookup")
        .expect("checkpoint exists");
    assert_eq!(checkpoint.state, ReviewCheckpointState::InReview);
    let transitions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_event
         WHERE event_type = 'review.checkpoint_state_changed'
           AND dedupe_key = ?",
    )
    .bind(format!(
        "review-checkpoint-in-review:{}",
        active.checkpoint.id
    ))
    .fetch_one(w.db.pool())
    .await
    .expect("checkpoint event count");
    assert_eq!(transitions, 1);
}

#[tokio::test]
async fn review_range_independence_excludes_contributors_and_producer_context() {
    let w = world().await;
    let active = activated(&w).await;
    drop_triggers(
        w.db.pool(),
        "work_unit",
        &["work_unit_range_review_allocation"],
    )
    .await;
    assert_rejected(
        execute(
            w.db.pool(),
            "UPDATE work_unit SET assigned_actor_kind = 'human', assigned_actor_id = ?
             WHERE id = ?",
            &[&w.owner, &active.review_unit],
        )
        .await,
        "exact range review independence",
    );
    for (actor_kind, actor_id) in [("human", &w.owner), ("agent", &w.producer)] {
        assert_rejected(
            insert_execution(
                &w,
                &new_uuid_v4(),
                "reviewer",
                actor_kind,
                actor_id,
                &active.review_unit,
                "running",
                None,
            )
            .await,
            "exact range review independence",
        );
    }
    let produced = insert_session(&w, &w.producer, None).await;
    ok(
        w.db.pool(),
        "UPDATE execution SET harness_session_id = ? WHERE id = ?",
        &[&produced, &active.producer_execution],
    )
    .await;
    let forked = insert_session(&w, &w.producer, Some(&produced)).await;
    assert_rejected(
        insert_execution(
            &w,
            &new_uuid_v4(),
            "reviewer",
            "agent",
            &w.producer,
            &active.review_unit,
            "running",
            Some(&forked),
        )
        .await,
        "without the producer context",
    );
    let fresh = insert_session(&w, &w.producer, None).await;
    insert_execution(
        &w,
        &new_uuid_v4(),
        "reviewer",
        "agent",
        &w.producer,
        &active.review_unit,
        "running",
        Some(&fresh),
    )
    .await
    .expect("same Agent profile in an isolated session may review");
}

#[tokio::test]
async fn review_range_result_review_execution_guard_is_unchanged() {
    let w = world().await;
    let unit = insert_test_work_unit(&w.db, &w.task, &w.producer, "reviewer", false, None).await;
    assert_rejected(
        insert_execution(
            &w,
            &new_uuid_v4(),
            "reviewer",
            "agent",
            &w.reviewer,
            &unit,
            "running",
            None,
        )
        .await,
        "WorkUnit Execution violates exact review independence or readiness",
    );
}

#[tokio::test]
async fn review_range_reviewer_workspace_is_pinned_to_the_range_head() {
    let mut guards = EXECUTION_GUARDS.to_vec();
    guards.push("work_unit_range_review_admission_guard");
    let w = world_keeping(&guards).await;
    // Producer rows are not range WorkUnits, so the range guard ignores them.
    let active = activated(&w).await;
    assert_rejected(
        insert_execution(
            &w,
            &new_uuid_v4(),
            "reviewer",
            "agent",
            &w.reviewer,
            &active.review_unit,
            "running",
            None,
        )
        .await,
        "FORGE_WU_ADMISSION_REVIEW_GROUP_UNAVAILABLE",
    );
    let group = new_uuid_v4();
    let now = now_rfc3339();
    ok(
        w.db.pool(),
        "INSERT INTO workspace_group (id, task_id, work_unit_id, root_path, created_at)
         VALUES (?, ?, ?, '/tmp/forge-review-range-group', ?)",
        &[&group, &w.task, &active.review_unit, &now],
    )
    .await;
    drop_triggers(w.db.pool(), "workspace", &[]).await;
    for (sha, accepted) in [("base-sha", false), ("head-sha", true)] {
        let workspace = new_uuid_v4();
        ok(
            w.db.pool(),
            "INSERT INTO workspace (
                id, task_id, repo_id, worktree_path, branch, status, before_sha,
                created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, 'ready', ?, ?, ?)",
            &[
                &workspace,
                &w.task,
                &w.repo,
                &format!("/tmp/forge-review-range-{sha}"),
                &format!("review/{sha}"),
                sha,
                &now,
                &now,
            ],
        )
        .await;
        let scoped = execute(
            w.db.pool(),
            "INSERT INTO workspace_scope (
                workspace_id, task_id, repo_id, scope_kind, work_unit_id, created_at,
                workspace_group_id
             ) VALUES (?, ?, ?, 'work_unit', ?, ?, ?)",
            &[
                &workspace,
                &w.task,
                &w.repo,
                &active.review_unit,
                &now,
                &group,
            ],
        )
        .await;
        if accepted {
            scoped.expect("reviewer scope at the range head");
        } else {
            assert_rejected(scoped, "outside its exact pinned group");
        }
    }
    insert_execution(
        &w,
        &new_uuid_v4(),
        "reviewer",
        "agent",
        &w.reviewer,
        &active.review_unit,
        "running",
        None,
    )
    .await
    .expect("prepared read-only group admits the reviewer");
}

#[tokio::test]
async fn review_range_report_ledger_is_atomic_and_p0_is_never_waivable() {
    let w = world().await;
    let active = activated(&w).await;
    let report = reported(&w, &active).await;
    let findings = ReviewLedgerRepo::list_review_findings(
        &w.db,
        &w.task,
        ReviewFindingFilter {
            repo_id: Some(w.repo.clone()),
            severity: Some(ReviewFindingSeverity::P1),
            finding_ids: None,
        },
        PageRequest {
            cursor: None,
            limit: 10,
            include_total: false,
            sort_by: SortBy::CreatedAt,
            sort_order: SortOrder::Desc,
        },
    )
    .await
    .expect("findings");
    assert_eq!(findings.items, vec![report.p1.clone()]);

    let revision = coverage_revision(&w).await;
    let (decision, resolution) = waiver(&w, &report.p0);
    let refused =
        ReviewLedgerRepo::waive_review_finding(&w.db, revision, decision, resolution, Vec::new())
            .await
            .expect_err("P0 is never waivable");
    assert!(matches!(refused, DbError::Check(message) if message == "review.finding.not_waivable"));
    // The database refuses it independently of the writer.
    let (decision, _) = waiver(&w, &report.p0);
    assert!(CollaborationRepo::create_proposal(
        &w.db,
        decision.proposal,
        event(&w.task, &w.owner, &report.p0.id),
    )
    .await
    .is_err());

    let (decision, resolution) = waiver(&w, &report.p1);
    let stale = ReviewLedgerRepo::waive_review_finding(
        &w.db,
        revision - 1,
        decision.clone(),
        resolution.clone(),
        Vec::new(),
    )
    .await
    .expect_err("stale coverage revision");
    assert!(matches!(stale, DbError::VersionConflict));
    ReviewLedgerRepo::waive_review_finding(
        &w.db,
        revision,
        decision,
        resolution.clone(),
        Vec::new(),
    )
    .await
    .expect("P1 waiver");
    assert_eq!(coverage_revision(&w).await, revision + 1);
    let rows = ReviewLedgerRepo::load_review_coverage_rows(&w.db, &w.task, &w.repo)
        .await
        .expect("rows");
    assert_eq!(rows.resolutions, vec![resolution]);
    assert_eq!(rows.findings.len(), 2);
    assert_eq!(rows.reports.len(), 1);
    assert_eq!(rows.integrations.len(), 1, "single repository integration");
    assert_eq!(rows.checkpoints[0].state, ReviewCheckpointState::Reviewed);
    assert_rejected(
        execute(
            w.db.pool(),
            "UPDATE review_finding SET severity = 'P3'",
            &[],
        )
        .await,
        "review_finding is immutable",
    );
}

#[tokio::test]
async fn review_range_waiver_accepts_active_task_member_and_rejects_nonmember() {
    let w = world().await;
    let active = activated(&w).await;
    let report = reported(&w, &active).await;
    let coverage = coverage_revision(&w).await;

    let nonmember = seed_user(&w.db).await;
    let (decision, resolution) = waiver_for(&w, &report.p1, &nonmember);
    let refused =
        ReviewLedgerRepo::waive_review_finding(&w.db, coverage, decision, resolution, Vec::new())
            .await
            .expect_err("a Human without Task membership cannot waive");
    assert!(matches!(
        refused,
        DbError::Check(message)
            if message == "review waiver requires an active Task member or Project owner/admin"
    ));

    // Seed an otherwise exact approved Decision directly to exercise the SQL
    // resolution guard independently of the repository authority check.
    let (decision, resolution) = waiver_for(&w, &report.p1, &nonmember);
    let decision_id = decision.decision.id.clone();
    CollaborationRepo::create_proposal(
        &w.db,
        decision.proposal,
        event(&w.task, &w.owner, &report.p1.id),
    )
    .await
    .expect("proposal fixture");
    CollaborationRepo::create_decision(
        &w.db,
        decision.decision,
        event(&w.task, &w.owner, &decision_id),
    )
    .await
    .expect("decision fixture");
    let unauthorized_resolution = execute(
        w.db.pool(),
        "INSERT INTO review_finding_resolution (
            id, finding_id, task_id, repo_id, outcome, anchor_commit, report_artifact_id,
            decision_id, waiver_reference, evidence, actor_kind, actor_id, created_at
         ) VALUES (?, ?, ?, ?, 'waived', ?, NULL, ?, 'RISK-1', 'accepted', 'human', ?, ?)",
        &[
            &resolution.id,
            &resolution.finding_id,
            &resolution.task_id,
            &resolution.repo_id,
            &resolution.anchor_commit,
            &decision_id,
            &nonmember,
            &resolution.created_at,
        ],
    )
    .await;
    assert_rejected(
        unauthorized_resolution,
        "FORGE_REVIEW_FINDING_RESOLUTION_NOT_AUTHORIZED",
    );

    let member = seed_user(&w.db).await;
    ensure_task_role(&w.db, &w.task, "waiver_approver").await;
    let role_id: String = sqlx::query_scalar(
        "SELECT id FROM task_role WHERE task_id = ? AND role = 'waiver_approver'",
    )
    .bind(&w.task)
    .fetch_one(w.db.pool())
    .await
    .expect("waiver TaskRole");
    let now = now_rfc3339();
    RoleMembershipRepo::add(
        &w.db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: role_id,
            actor_kind: ActorKind::Human,
            actor_id: member.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("active Human Task membership");
    let (decision, resolution) = waiver_for(&w, &report.p1, &member);
    ReviewLedgerRepo::waive_review_finding(
        &w.db,
        coverage_revision(&w).await,
        decision,
        resolution.clone(),
        Vec::new(),
    )
    .await
    .expect("active Task member can waive P1");
    assert_eq!(
        ReviewLedgerRepo::list_review_finding_resolutions(&w.db, &report.p1.id)
            .await
            .expect("resolutions"),
        vec![resolution]
    );
}

#[tokio::test]
async fn pending_correction_blocks_same_repository_admission_until_integration() {
    let w = world_keeping(&["review_correction_execution_barrier_guard"]).await;
    let active = activated(&w).await;
    let report = reported(&w, &active).await;
    let now = now_rfc3339();
    let first_correction = new_uuid_v4();
    let second_correction = new_uuid_v4();
    let mut first_unit = activation(&w, &active.checkpoint, &active.integration, &[])
        .await
        .work_unit;
    first_unit.id = first_correction.clone();
    first_unit.role = "implementer".to_owned();
    first_unit.requires_integration = true;
    let mut second_unit = first_unit.clone();
    second_unit.id = second_correction.clone();
    let write = ApplyReviewCorrections {
        round: ReviewReworkRound {
            report_artifact_id: report.report_artifact.clone(),
            task_id: w.task.clone(),
            round: 1,
            request_id: None,
            created_by: ActorRef::Human(w.owner.clone()),
            idempotency_key: "correction-barrier-round".to_owned(),
            created_at: now.clone(),
        },
        work_units: vec![first_unit, second_unit],
        dependencies: Vec::new(),
        links: vec![
            ReviewCorrectionLink {
                correction_work_unit_id: first_correction.clone(),
                finding_id: report.p1.id.clone(),
                task_id: w.task.clone(),
                repo_id: w.repo.clone(),
                report_artifact_id: report.report_artifact.clone(),
                base_commit: active.range.head_commit.clone(),
                created_at: now.clone(),
            },
            ReviewCorrectionLink {
                correction_work_unit_id: second_correction.clone(),
                finding_id: report.p0.id.clone(),
                task_id: w.task.clone(),
                repo_id: w.repo.clone(),
                report_artifact_id: report.report_artifact.clone(),
                base_commit: active.range.head_commit.clone(),
                created_at: now.clone(),
            },
        ],
        max_rework_rounds: 1,
        events: Vec::new(),
    };
    ReviewLedgerRepo::apply_review_corrections(&w.db, write)
        .await
        .expect("two canonical corrections write");

    let barrier: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM review_correction_pending_repo_barrier
         WHERE task_id = ? AND work_unit_id = ?",
    )
    .bind(&w.task)
    .bind(&second_correction)
    .fetch_one(w.db.pool())
    .await
    .expect("pending same-repository barrier");
    assert_eq!(barrier, 1);
    let rejected = insert_execution(
        &w,
        &new_uuid_v4(),
        "implementer",
        "agent",
        &w.producer,
        &second_correction,
        "running",
        None,
    )
    .await
    .expect_err("pending same-repository correction blocks admission");
    assert!(rejected
        .to_string()
        .contains("FORGE_REVIEW_CORRECTION_PREREQUISITE_PENDING"));

    let duplicate_unit = insert_test_work_unit(
        &w.db,
        &w.task,
        &w.producer,
        "implementer",
        true,
        Some(&w.producer),
    )
    .await;
    let duplicate = sqlx::query(
        "INSERT INTO review_correction_link (
            correction_work_unit_id, finding_id, task_id, repo_id,
            report_artifact_id, base_commit, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&duplicate_unit)
    .bind(&report.p1.id)
    .bind(&w.task)
    .bind(&w.repo)
    .bind(&report.report_artifact)
    .bind(&active.range.head_commit)
    .bind(&now)
    .execute(w.db.pool())
    .await
    .expect_err("a pending owner rejects a concurrent duplicate link");
    assert!(duplicate
        .to_string()
        .contains("FORGE_REVIEW_CORRECTION_OWNER_ACTIVE"));

    // Completed but not integrated still owns the repository fence.
    drop_triggers(w.db.pool(), "work_unit", &[]).await;
    sqlx::query("UPDATE work_unit SET status = 'completed' WHERE id = ?")
        .bind(&first_correction)
        .execute(w.db.pool())
        .await
        .expect("first correction completes technically");
    let still_pending: i64 = sqlx::query_scalar(
        "SELECT pending_owner FROM review_correction_ownership
         WHERE correction_work_unit_id = ?",
    )
    .bind(&first_correction)
    .fetch_one(w.db.pool())
    .await
    .expect("completed-unintegrated ownership");
    assert_eq!(still_pending, 1);
    let still_blocked = insert_execution(
        &w,
        &new_uuid_v4(),
        "implementer",
        "agent",
        &w.producer,
        &second_correction,
        "running",
        None,
    )
    .await
    .expect_err("completed-unintegrated correction still blocks admission");
    assert!(still_blocked
        .to_string()
        .contains("FORGE_REVIEW_CORRECTION_PREREQUISITE_PENDING"));

    // A successful integration releases the earlier owner. The other correction
    // is then admissible without waiting for an unrelated review or Agent slot.
    let execution_id: String =
        sqlx::query_scalar("SELECT id FROM execution WHERE work_unit_id = ? LIMIT 1")
            .bind(&w.producer_unit)
            .fetch_one(w.db.pool())
            .await
            .expect("fixture execution");
    let parent = new_uuid_v4();
    let child = new_uuid_v4();
    let integrated_head = "correction-integrated-sha";
    let integration_key = format!("correction-barrier:{first_correction}");
    ok(
        w.db.pool(),
        "INSERT INTO work_unit_integration (
            id, task_id, work_unit_id, execution_id, source_workspace_id, source_branch,
            source_sha, target_workspace_id, target_branch, target_before_sha,
            target_after_sha, operation_idempotency_key, outcome, started_at, finished_at,
            created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 'work', ?, ?, 'integration/main', 'head-sha', ?, ?,
                   'success', ?, ?, ?, ?)",
        &[
            &parent,
            &w.task,
            &first_correction,
            &execution_id,
            &w.workspace,
            integrated_head,
            &w.workspace,
            integrated_head,
            &integration_key,
            &now,
            &now,
            &now,
            &now,
        ],
    )
    .await;
    ok(
        w.db.pool(),
        "INSERT INTO work_unit_repository_integration (
            id, work_unit_integration_id, task_id, work_unit_id, execution_id,
            repository_set_revision, repo_id, source_workspace_id, source_branch, source_sha,
            target_workspace_id, target_branch, target_before_sha, target_after_sha, outcome,
            started_at, finished_at, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 1, ?, ?, 'work', ?, ?, 'integration/main', 'head-sha', ?,
                   'success', ?, ?, ?, ?)",
        &[
            &child,
            &parent,
            &w.task,
            &first_correction,
            &execution_id,
            &w.repo,
            &w.workspace,
            integrated_head,
            &w.workspace,
            integrated_head,
            &now,
            &now,
            &now,
            &now,
        ],
    )
    .await;
    let released: i64 = sqlx::query_scalar(
        "SELECT pending_owner FROM review_correction_ownership
         WHERE correction_work_unit_id = ?",
    )
    .bind(&first_correction)
    .fetch_one(w.db.pool())
    .await
    .expect("integrated ownership");
    assert_eq!(released, 0);
    insert_execution(
        &w,
        &new_uuid_v4(),
        "implementer",
        "agent",
        &w.producer,
        &second_correction,
        "running",
        None,
    )
    .await
    .expect("successful integration releases the same-repository admission fence");
}

#[tokio::test]
async fn review_range_corrections_are_budgeted_idempotent_and_torn_down_with_project() {
    let w = world().await;
    let active = activated(&w).await;
    let report = reported(&w, &active).await;
    let now = now_rfc3339();
    let correction = new_uuid_v4();
    let mut unit = activation(&w, &active.checkpoint, &active.integration, &[])
        .await
        .work_unit;
    unit.id = correction.clone();
    unit.role = "implementer".to_owned();
    unit.requires_integration = true;
    let input = ApplyReviewCorrections {
        round: ReviewReworkRound {
            report_artifact_id: report.report_artifact.clone(),
            task_id: w.task.clone(),
            round: 1,
            request_id: None,
            created_by: ActorRef::Human(w.owner.clone()),
            idempotency_key: "round-1".to_owned(),
            created_at: now.clone(),
        },
        work_units: vec![unit],
        dependencies: Vec::new(),
        links: vec![ReviewCorrectionLink {
            correction_work_unit_id: correction,
            finding_id: report.p1.id.clone(),
            task_id: w.task.clone(),
            repo_id: w.repo.clone(),
            report_artifact_id: report.report_artifact.clone(),
            base_commit: "head-sha".to_owned(),
            created_at: now,
        }],
        max_rework_rounds: 0,
        events: Vec::new(),
    };
    assert!(
        ReviewLedgerRepo::apply_review_corrections(&w.db, input.clone())
            .await
            .is_err(),
        "exhausted round budget"
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        0
    );
    let input = ApplyReviewCorrections {
        max_rework_rounds: 1,
        ..input
    };
    let first = ReviewLedgerRepo::apply_review_corrections(&w.db, input.clone())
        .await
        .expect("correction round");
    let replay = ReviewLedgerRepo::apply_review_corrections(&w.db, input)
        .await
        .expect("replay");
    assert_eq!(first, replay);
    assert_eq!(
        ReviewLedgerRepo::count_review_rework_rounds(&w.db, &w.task)
            .await
            .expect("count"),
        1
    );

    ProjectRepo::delete(&w.db, &w.project, Some(&w.owner))
        .await
        .expect("Project teardown removes review history");
    for table in [
        "task_review_policy_revision",
        "task_review_coverage_state",
        "review_range",
        "review_checkpoint",
        "review_range_report",
        "review_finding",
        "review_finding_location",
        "review_correction_link",
        "review_rework_round",
        "range_human_decision_supersession",
        "work_unit_review_range",
        "review_range_contributor",
    ] {
        assert_eq!(
            count(w.db.pool(), &format!("SELECT COUNT(*) FROM {table}")).await,
            0,
            "{table}"
        );
    }
}

struct CorrectionAuthority {
    request_id: String,
    triage_execution: String,
    triage_digest: String,
    decision_id: String,
}

const V195_DECISION_OPTIONS: &str = r#"[
    {"id":"correct","label":"Correct","description":"Fix the findings.",
     "consequence":"Open bounded corrections.","authority_effect":"none"},
    {"id":"keep_open","label":"Keep open","description":"Keep the findings open.",
     "consequence":"No correction.","authority_effect":"none"}
]"#;

#[allow(clippy::too_many_arguments)]
async fn insert_answered_correct_decision(
    w: &World,
    request_id: &str,
    decision_id: &str,
    source_id: &str,
    raised_by_execution_id: &str,
    answered_at: &str,
    correct_finding_ids: &[&str],
    human_finding_ids: &[&str],
) {
    let now = now_rfc3339();
    let (report_artifact_id, report_digest): (String, String) = sqlx::query_as(
        "SELECT review_report_artifact_id, review_report_digest
         FROM task_coordination_request WHERE id = ? AND task_id = ?",
    )
    .bind(request_id)
    .bind(&w.task)
    .fetch_one(w.db.pool())
    .await
    .expect("source request report");
    let binding = serde_json::json!({
        "request_id": request_id,
        "request_kind": "review_findings",
        "authorization_version": 1,
        "source_subject": {
            "kind": "commit_range",
            "review_report_artifact_id": report_artifact_id,
            "report_digest": report_digest,
            "correct_finding_ids": correct_finding_ids,
            "human_finding_ids": human_finding_ids,
        }
    })
    .to_string();
    ok(
        w.db.pool(),
        "INSERT INTO human_decision_request (
            id, task_id, source_kind, source_id, raised_by_execution_id,
            authorization_version, question, options_json, recommended_option_id,
            recommendation_rationale, evidence_links_json, max_authority_effect,
            state, answered_by_user_id, answered_option_id, answer_note, answered_at,
            resume_request_id, resume_binding_json, version, created_at, updated_at
         ) VALUES (?, ?, 'coordination_request', ?, ?, 1, 'Correct these range findings?',
                   ?, NULL, NULL, '[]', 'none', 'answered', ?, 'correct', NULL, ?, NULL,
                   ?, 2, ?, ?)",
        &[
            decision_id,
            &w.task,
            source_id,
            raised_by_execution_id,
            V195_DECISION_OPTIONS,
            &w.owner,
            answered_at,
            &binding,
            &now,
            &now,
        ],
    )
    .await;
}

async fn source_view_count(w: &World, view: &str, request_id: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {view} WHERE request_id = ?"))
        .bind(request_id)
        .fetch_one(w.db.pool())
        .await
        .unwrap_or_else(|error| panic!("{view}: {error}"))
}

async fn consumed_rework(w: &World) -> i64 {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT consumed FROM task_rework_consumption WHERE task_id = ?), 0)",
    )
    .bind(&w.task)
    .fetch_one(w.db.pool())
    .await
    .expect("rework consumption")
}

async fn correction_fixture() -> (World, Activated, Reported, CorrectionAuthority) {
    correction_fixture_on(world().await, true).await
}

async fn correction_fixture_on(
    w: World,
    advance_head: bool,
) -> (World, Activated, Reported, CorrectionAuthority) {
    let active = activated(&w).await;
    let report = reported(&w, &active).await;
    let now = now_rfc3339();
    for table in [
        "task_coordination_request",
        "task_review_triage",
        "human_decision_request",
        "review_finding_resolution",
        "work_unit_repository",
        "task_repository_set_revision_repo",
    ] {
        drop_triggers(w.db.pool(), table, &[]).await;
    }

    ensure_task_role(&w.db, &w.task, "coordinator").await;
    let coordinator_role: String =
        sqlx::query_scalar("SELECT id FROM task_role WHERE task_id = ? AND role = 'coordinator'")
            .bind(&w.task)
            .fetch_one(w.db.pool())
            .await
            .expect("coordinator role");
    ok(
        w.db.pool(),
        "UPDATE task_role_capability_configuration SET configuration_json = ?
         WHERE task_role_id = ?",
        &[
            r#"{"schema_version":1,"display_label":null,"capabilities":["orchestration"],"rework":null}"#,
            &coordinator_role,
        ],
    )
    .await;
    RoleMembershipRepo::add(
        &w.db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: coordinator_role.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: w.producer.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("coordinator membership");

    let envelope = serde_json::json!({
        "schema_version": 2,
        "orchestrator_reviews_findings": 1,
        "allow_repository_write": true,
    });
    ok(
        w.db.pool(),
        "UPDATE task_coordination SET mode = 'prepare_and_execute',
            coordinator_task_role_id = ?, coordinator_actor_kind = 'agent',
            coordinator_actor_id = ?, authorization_version = 1, team_digest = ?,
            envelope_json = ?, envelope_digest = ?, requested_by = ?,
            revoked_at = NULL, team_stale = 0 WHERE task_id = ?",
        &[
            &coordinator_role,
            &w.producer,
            &digest('t'),
            &envelope.to_string(),
            &digest('e'),
            &w.owner,
            &w.task,
        ],
    )
    .await;

    TaskLifecycleRepo::transition_task_dispatch(
        &w.db,
        TransitionTaskDispatch {
            task_id: w.task.clone(),
            operation: TaskDispatchOperation::Launch,
            state: TaskDispatchState::Running,
            expected_intent_version: 1,
            requested_by_kind: "human".to_owned(),
            requested_by_id: Some(w.owner.clone()),
            reason: Some("V195 correction fixture".to_owned()),
            idempotency_key: format!("v195-launch-{}", w.task),
            request_digest: digest('l'),
            receipt_id: new_uuid_v4(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("Task dispatch runs");

    // The report reviewed `head-sha`; an optional later local integration
    // advances HEAD so the exact Human historical-HEAD source can be exercised.
    if advance_head {
        let latest_integration = integrate(&w, &active.producer_execution, "head2-sha").await;
        ok(
            w.db.pool(),
            "UPDATE work_unit_repository_integration SET started_at = '9999-12-31T23:59:59.999Z'
             WHERE id = ?",
            &[&latest_integration],
        )
        .await;
    }

    let report_execution: String = sqlx::query_scalar(
        "SELECT execution_id FROM review_range_report WHERE report_artifact_id = ?",
    )
    .bind(&report.report_artifact)
    .fetch_one(w.db.pool())
    .await
    .expect("report producer execution");
    let task_version: i64 = sqlx::query_scalar("SELECT version FROM task WHERE id = ?")
        .bind(&w.task)
        .fetch_one(w.db.pool())
        .await
        .expect("Task version");
    let request_id = new_uuid_v4();
    let brief = serde_json::json!({
        "context": {
            "authorization_version": 1,
            "task_version": task_version,
            "team_digest": digest('t'),
            "envelope_digest": digest('e'),
            "review_report_artifact_id": report.report_artifact.clone(),
            "review_report_digest": digest('3'),
        }
    })
    .to_string();
    ok(
        w.db.pool(),
        "INSERT INTO task_coordination_request (
            id, task_id, authorization_version, mode, brief_json, objective_digest,
            request_digest, idempotency_key, state, execution_id, version, created_at,
            updated_at, completed_at, kind, review_report_artifact_id,
            review_report_digest, review_producer_execution_id
         ) VALUES (?, ?, 1, 'prepare_and_execute', ?, ?, ?, ?, 'triaged', ?, 2, ?, ?, ?,
                   'review_findings', ?, ?, ?)",
        &[
            &request_id,
            &w.task,
            &brief,
            &digest('o'),
            &digest('r'),
            &format!("v195-request-{request_id}"),
            &active.producer_execution,
            &now,
            &now,
            &now,
            &report.report_artifact,
            &digest('3'),
            &report_execution,
        ],
    )
    .await;
    let triage_digest = digest('d');
    ok(
        w.db.pool(),
        "INSERT INTO task_review_triage (
            review_report_artifact_id, task_id, report_digest, execution_id,
            authorization_version, disposition, rationale, instructions,
            decision_digest, review_work_unit_id, created_at
         ) VALUES (?, ?, ?, ?, 1, 'correct', 'V195 fixture', '', ?, ?, ?)",
        &[
            &report.report_artifact,
            &w.task,
            &digest('3'),
            &active.producer_execution,
            &triage_digest,
            &active.review_unit,
            &now,
        ],
    )
    .await;
    ok(
        w.db.pool(),
        "INSERT INTO review_finding_triage (
            finding_id, request_id, task_id, report_artifact_id, execution_id,
            authorization_version, disposition, rationale, instructions, created_at
         ) VALUES (?, ?, ?, ?, ?, 1, 'correct', 'V195 fixture', '', ?)",
        &[
            &report.p1.id,
            &request_id,
            &w.task,
            &report.report_artifact,
            &active.producer_execution,
            &now,
        ],
    )
    .await;

    ok(
        w.db.pool(),
        "INSERT INTO review_rework_round (
            report_artifact_id, task_id, round, request_id, created_by_kind,
            created_by_id, idempotency_key, created_at
         ) VALUES (?, ?, 1, NULL, 'human', ?, ?, ?)",
        &[
            &report.report_artifact,
            &w.task,
            &w.owner,
            &format!("v195-round-{}", report.report_artifact),
            &now,
        ],
    )
    .await;

    let decision_id = new_uuid_v4();
    let decision_binding = serde_json::json!({
        "request_id": request_id,
        "request_kind": "review_findings",
        "authorization_version": 1,
        "source_subject": {
            "kind": "commit_range",
            "review_report_artifact_id": report.report_artifact.clone(),
            "report_digest": digest('3'),
            "correct_finding_ids": [report.p1.id.clone()],
            "human_finding_ids": [report.p0.id.clone()],
        }
    })
    .to_string();
    ok(
        w.db.pool(),
        "INSERT INTO human_decision_request (
            id, task_id, source_kind, source_id, raised_by_execution_id,
            authorization_version, question, options_json, recommended_option_id,
            recommendation_rationale, evidence_links_json, max_authority_effect,
            state, answered_by_user_id, answered_option_id, answer_note, answered_at,
            resume_request_id, resume_binding_json, version, created_at, updated_at
         ) VALUES (?, ?, 'coordination_request', ?, ?, 1, 'Correct these range findings?',
                   ?, NULL, NULL, '[]', 'none', 'answered', ?, 'correct', NULL, ?, NULL,
                   ?, 2, ?, ?)",
        &[
            &decision_id,
            &w.task,
            &request_id,
            &active.producer_execution,
            V195_DECISION_OPTIONS,
            &w.owner,
            &now,
            &decision_binding,
            &now,
            &now,
        ],
    )
    .await;

    let triage_execution = active.producer_execution.clone();
    (
        w,
        active,
        report,
        CorrectionAuthority {
            request_id,
            triage_execution,
            triage_digest,
            decision_id,
        },
    )
}

async fn second_reported(w: &World) -> Reported {
    let latest_integration: String = sqlx::query_scalar(
        "SELECT id FROM work_unit_repository_integration
         WHERE task_id = ? AND target_after_sha = 'head2-sha'
         ORDER BY started_at DESC, id DESC LIMIT 1",
    )
    .bind(&w.task)
    .fetch_one(w.db.pool())
    .await
    .expect("second integration");
    let checkpoint = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
        &w.db,
        queued(w, "head2-sha", ReviewCheckpointReason::Baseline),
    )
    .await
    .expect("second queued checkpoint");
    let input = activation(w, &checkpoint, &latest_integration, &[]).await;
    let range = input.range.clone();
    let review_unit = input.work_unit.id.clone();
    let checkpoint = ReviewCheckpointRepo::activate_review_checkpoint(&w.db, input)
        .await
        .expect("second activation");
    reported(
        w,
        &Activated {
            checkpoint,
            range,
            review_unit,
            producer_execution: latest_integration.clone(),
            integration: latest_integration,
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn correction_batch(
    w: &World,
    active: &Activated,
    report: &Reported,
    authority: &CorrectionAuthority,
    source_kind: ReviewCorrectionBatchSource,
    source_id: &str,
    base_commit: &str,
    finding_id: &str,
    suffix: &str,
) -> (ApplyReviewCorrectionBatch, String) {
    let now = now_rfc3339();
    let created_by = match source_kind {
        ReviewCorrectionBatchSource::HumanDecisionCorrect => ActorRef::Human(w.owner.clone()),
        ReviewCorrectionBatchSource::RecoveryTriage => ActorRef::Agent(w.producer.clone()),
    };
    let mut unit = activation(w, &active.checkpoint, &active.integration, &[])
        .await
        .work_unit;
    unit.id = new_uuid_v4();
    unit.title = format!("V195 correction {suffix}");
    unit.scope = "V195 exact correction batch".to_owned();
    unit.role = "implementer".to_owned();
    unit.requires_integration = true;
    unit.created_by = created_by.clone();
    unit.created_at = now.clone();
    let work_unit_id = unit.id.clone();
    let round = consumed_rework(w).await + 1;
    let input = ApplyReviewCorrectionBatch {
        batch: CreateReviewCorrectionBatch {
            id: new_uuid_v4(),
            task_id: w.task.clone(),
            report_artifact_id: report.report_artifact.clone(),
            request_id: authority.request_id.clone(),
            round,
            triage_execution_id: authority.triage_execution.clone(),
            triage_authorization_version: 1,
            triage_decision_digest: authority.triage_digest.clone(),
            source_kind,
            source_id: source_id.to_owned(),
            finding_ids: vec![finding_id.to_owned()],
            work_unit_ids: vec![work_unit_id.clone()],
            idempotency_key: format!("v195-batch-{suffix}"),
            created_by,
            created_at: now.clone(),
        },
        work_units: vec![unit],
        dependencies: Vec::new(),
        links: vec![ReviewCorrectionLink {
            correction_work_unit_id: work_unit_id.clone(),
            finding_id: finding_id.to_owned(),
            task_id: w.task.clone(),
            repo_id: w.repo.clone(),
            report_artifact_id: report.report_artifact.clone(),
            base_commit: base_commit.to_owned(),
            created_at: now,
        }],
        max_rework_rounds: 8,
        events: Vec::new(),
    };
    (input, work_unit_id)
}

fn batch_trigger_rejection(error: DbError, label: &str) {
    assert!(
        error
            .to_string()
            .contains("Review correction batch must bind its exact source, report, triage, scope, links and budget slot"),
        "{label}: {error}"
    );
}

async fn set_rework_budget(w: &World, max_rework_rounds: i64) {
    let now = now_rfc3339();
    sqlx::query(
        "UPDATE task_autonomy_limits
         SET max_rework_rounds = ?, version = version + 1, updated_at = ?
         WHERE task_id = ?",
    )
    .bind(max_rework_rounds)
    .bind(&now)
    .bind(&w.task)
    .execute(w.db.pool())
    .await
    .expect("rework budget updates");
}

/// Seeds exact durable receipts for earlier rounds. The shared consumption view
/// deliberately counts rework receipts, review rounds and correction batches, so
/// this reaches an authorized later range round without inventing review reports.
async fn seed_consumed_rework_through(w: &World, target: i64) {
    let consumed = consumed_rework(w).await;
    assert!(consumed <= target, "consumption already exceeds target");
    if consumed == target {
        return;
    }
    drop_triggers(w.db.pool(), "artifact", &[]).await;
    let now = now_rfc3339();
    for round in (consumed + 1)..=target {
        let artifact_id = new_uuid_v4();
        let receipt_id = new_uuid_v4();
        let round = round.to_string();
        ok(
            w.db.pool(),
            "INSERT INTO artifact (
                id, task_id, kind, storage_kind, content, metadata_json, created_at
             ) VALUES (?, ?, 'review_report', 'inline', '{}', '{}', ?)",
            &[&artifact_id, &w.task, &now],
        )
        .await;
        ok(
            w.db.pool(),
            "INSERT INTO task_rework_receipt (
                id, task_id, idempotency_key, request_digest,
                review_report_artifact_id, reviewed_work_unit_id,
                reviewed_work_unit_version, correction_work_unit_id,
                review_work_unit_id, round, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?)",
            &[
                &receipt_id,
                &w.task,
                &format!("v197-consumed-{round}"),
                &digest('7'),
                &artifact_id,
                &w.producer_unit,
                &w.producer_unit,
                &w.producer_unit,
                &round,
                &now,
            ],
        )
        .await;
    }
    assert_eq!(consumed_rework(w).await, target);
}

#[tokio::test]
async fn v195_historical_head_human_correction_succeeds_once_and_replays_exactly() {
    let (w, active, report, authority) = correction_fixture().await;
    assert_eq!(
        source_view_count(
            &w,
            "review_range_correction_request_current",
            &authority.request_id
        )
        .await,
        0,
        "automatic recovery still sees the historical report HEAD as stale"
    );
    assert_eq!(
        source_view_count(
            &w,
            "review_range_correction_human_source_current",
            &authority.request_id
        )
        .await,
        1
    );
    let (input, work_unit_id) = correction_batch(
        &w,
        &active,
        &report,
        &authority,
        ReviewCorrectionBatchSource::HumanDecisionCorrect,
        &authority.decision_id,
        "head2-sha",
        &report.p1.id,
        "human-once",
    )
    .await;
    let first = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input.clone())
        .await
        .expect("exact Human historical-HEAD correction");
    let replay = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input)
        .await
        .expect("same receipt replays");
    assert_eq!(first, replay);
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_batch").await,
        1
    );
    assert_eq!(
        count(
            w.db.pool(),
            &format!("SELECT COUNT(*) FROM work_unit WHERE id = '{work_unit_id}'")
        )
        .await,
        1
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        1
    );
    assert_eq!(consumed_rework(&w).await, 2);
    let base: String = sqlx::query_scalar(
        "SELECT base_commit FROM review_correction_link WHERE correction_work_unit_id = ?",
    )
    .bind(&work_unit_id)
    .fetch_one(w.db.pool())
    .await
    .expect("correction base");
    assert_eq!(base, "head2-sha");
}

#[tokio::test]
async fn v195_recovery_triage_still_rejects_the_same_historical_head_source() {
    let (w, active, report, authority) = correction_fixture().await;
    assert_eq!(
        source_view_count(
            &w,
            "review_range_correction_request_current",
            &authority.request_id
        )
        .await,
        0
    );
    let (input, work_unit_id) = correction_batch(
        &w,
        &active,
        &report,
        &authority,
        ReviewCorrectionBatchSource::RecoveryTriage,
        &authority.request_id,
        "head2-sha",
        &report.p1.id,
        "recovery-stale",
    )
    .await;
    let error = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input)
        .await
        .expect_err("automatic recovery may not borrow the Human source check");
    batch_trigger_rejection(error, "recovery triage");
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_batch").await,
        0
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        0
    );
    assert_eq!(
        count(
            w.db.pool(),
            &format!("SELECT COUNT(*) FROM work_unit WHERE id = '{work_unit_id}'")
        )
        .await,
        0
    );
    assert_eq!(consumed_rework(&w).await, 1);
}

#[derive(Clone, Copy, Debug)]
enum HumanBatchMutation {
    Authorization,
    Team,
    Policy,
    Repositories,
    Paused,
    Revoked,
    NewerReviewedCheckpoint,
    NewerHumanAnswer,
    FindingResolved,
    WrongBase,
    UnboundFinding,
}

async fn assert_human_batch_rejected(mutation: HumanBatchMutation) {
    let (w, active, report, authority) = correction_fixture().await;
    let mut base_commit = "head2-sha".to_owned();
    let mut finding_id = report.p1.id.clone();
    let mut expected_source_rows = 1;
    match mutation {
        HumanBatchMutation::Authorization => {
            ok(
                w.db.pool(),
                "UPDATE task_coordination SET authorization_version = 2 WHERE task_id = ?",
                &[&w.task],
            )
            .await;
            expected_source_rows = 0;
        }
        HumanBatchMutation::Team => {
            ok(
                w.db.pool(),
                "UPDATE task_coordination SET team_digest = ? WHERE task_id = ?",
                &[&digest('x'), &w.task],
            )
            .await;
            expected_source_rows = 0;
        }
        HumanBatchMutation::Policy => {
            ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(&w, Some(1), 'f'))
                .await
                .expect("changed review policy");
            expected_source_rows = 0;
        }
        HumanBatchMutation::Repositories => {
            ok(
                w.db.pool(),
                "UPDATE task_repository_set_revision_repo SET role = 'context', position = 1
                 WHERE task_id = ? AND revision = 1 AND repo_id = ?",
                &[&w.task, &w.repo],
            )
            .await;
            expected_source_rows = 0;
        }
        HumanBatchMutation::Paused => {
            let dispatch = TaskLifecycleRepo::get_task_dispatch(&w.db, &w.task)
                .await
                .expect("dispatch reader")
                .expect("dispatch exists");
            TaskLifecycleRepo::transition_task_dispatch(
                &w.db,
                TransitionTaskDispatch {
                    task_id: w.task.clone(),
                    operation: TaskDispatchOperation::Pause,
                    state: TaskDispatchState::Paused,
                    expected_intent_version: dispatch.version,
                    requested_by_kind: "human".to_owned(),
                    requested_by_id: Some(w.owner.clone()),
                    reason: Some("V195 pause mutation".to_owned()),
                    idempotency_key: format!("v195-pause-{}", w.task),
                    request_digest: digest('p'),
                    receipt_id: new_uuid_v4(),
                    created_at: now_rfc3339(),
                },
            )
            .await
            .expect("Task dispatch pauses");
            expected_source_rows = 0;
        }
        HumanBatchMutation::Revoked => {
            ok(
                w.db.pool(),
                "UPDATE task_coordination SET revoked_at = ? WHERE task_id = ?",
                &[&now_rfc3339(), &w.task],
            )
            .await;
            expected_source_rows = 0;
        }
        HumanBatchMutation::NewerReviewedCheckpoint => {
            drop_triggers(w.db.pool(), "review_checkpoint", &[]).await;
            ok(
                w.db.pool(),
                "INSERT INTO review_checkpoint (
                    id, task_id, repo_id, state, reasons_json, attempt, base_commit,
                    head_commit, range_id, policy_revision, blocked_code,
                    blocked_detail_json, version, created_at, updated_at
                 ) VALUES (?, ?, ?, 'reviewed', '[\"baseline\"]', 2, 'base-sha',
                           'head-sha', ?, 1, NULL, NULL, 1, ?, ?)",
                &[
                    &new_uuid_v4(),
                    &w.task,
                    &w.repo,
                    &active.range.id,
                    &now_rfc3339(),
                    &now_rfc3339(),
                ],
            )
            .await;
            expected_source_rows = 0;
        }
        HumanBatchMutation::NewerHumanAnswer => {
            insert_answered_correct_decision(
                &w,
                &authority.request_id,
                &new_uuid_v4(),
                &format!("newer-answer-{}", new_uuid_v4()),
                &authority.triage_execution,
                "2099-01-01T00:00:00.000Z",
                &[&report.p1.id],
                &[],
            )
            .await;
        }
        HumanBatchMutation::FindingResolved => {
            ok(
                w.db.pool(),
                "INSERT INTO review_finding_resolution (
                    id, finding_id, task_id, repo_id, outcome, anchor_commit,
                    report_artifact_id, decision_id, waiver_reference, evidence,
                    actor_kind, actor_id, created_at
                 ) VALUES (?, ?, ?, ?, 'fixed', 'head2-sha', ?, NULL, NULL, 'resolved',
                           'agent', ?, ?)",
                &[
                    &new_uuid_v4(),
                    &report.p1.id,
                    &w.task,
                    &w.repo,
                    &report.report_artifact,
                    &w.reviewer,
                    &now_rfc3339(),
                ],
            )
            .await;
        }
        HumanBatchMutation::WrongBase => {
            base_commit = "head-sha".to_owned();
        }
        HumanBatchMutation::UnboundFinding => {
            finding_id = second_reported(&w).await.p1.id;
        }
    }
    assert_eq!(
        source_view_count(
            &w,
            "review_range_correction_human_source_current",
            &authority.request_id
        )
        .await,
        expected_source_rows,
        "{mutation:?}"
    );
    let (input, work_unit_id) = correction_batch(
        &w,
        &active,
        &report,
        &authority,
        ReviewCorrectionBatchSource::HumanDecisionCorrect,
        &authority.decision_id,
        &base_commit,
        &finding_id,
        &format!("{mutation:?}"),
    )
    .await;
    let error = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input)
        .await
        .expect_err("mutated Human correction must fail closed");
    if expected_source_rows == 1 {
        batch_trigger_rejection(error, &format!("{mutation:?}"));
    }
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_batch").await,
        0,
        "{mutation:?}"
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        0,
        "{mutation:?}"
    );
    assert_eq!(
        count(
            w.db.pool(),
            &format!("SELECT COUNT(*) FROM work_unit WHERE id = '{work_unit_id}'")
        )
        .await,
        0,
        "{mutation:?}"
    );
    assert_eq!(consumed_rework(&w).await, 1, "{mutation:?}");
}

macro_rules! human_batch_rejection_tests {
    ($($name:ident => $mutation:ident),+ $(,)?) => {
        $(
            #[tokio::test]
            async fn $name() {
                assert_human_batch_rejected(HumanBatchMutation::$mutation).await;
            }
        )+
    };
}

human_batch_rejection_tests! {
    v195_rejects_changed_authorization => Authorization,
    v195_rejects_changed_team => Team,
    v195_rejects_changed_policy => Policy,
    v195_rejects_changed_repository_scope => Repositories,
    v195_rejects_paused_dispatch => Paused,
    v195_rejects_revoked_coordination => Revoked,
    v195_rejects_newer_reviewed_checkpoint => NewerReviewedCheckpoint,
    v195_rejects_newer_human_answer => NewerHumanAnswer,
    v195_rejects_resolved_finding => FindingResolved,
    v195_rejects_stale_correction_base => WrongBase,
    v195_rejects_unbound_finding => UnboundFinding,
}

#[tokio::test]
async fn v197_automatic_range_correction_round_nine_replays_without_extra_consumption() {
    let (w, active, report, authority) = correction_fixture_on(world().await, false).await;
    assert_eq!(
        source_view_count(
            &w,
            "review_range_correction_request_current",
            &authority.request_id
        )
        .await,
        1,
        "automatic recovery sees its original report HEAD as current"
    );
    seed_consumed_rework_through(&w, 8).await;
    set_rework_budget(&w, 16).await;
    let (mut input, work_unit_id) = correction_batch(
        &w,
        &active,
        &report,
        &authority,
        ReviewCorrectionBatchSource::RecoveryTriage,
        &authority.request_id,
        "head-sha",
        &report.p1.id,
        "v197-auto-nine",
    )
    .await;
    assert_eq!(input.batch.round, 9);
    input.max_rework_rounds = 16;
    let first = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input.clone())
        .await
        .expect("authorized automatic round nine");
    assert_eq!(first.round, 9);
    let replay = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input)
        .await
        .expect("automatic round nine replays");
    assert_eq!(first, replay);
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_batch").await,
        1
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        1
    );
    assert_eq!(
        count(
            w.db.pool(),
            &format!("SELECT COUNT(*) FROM work_unit WHERE id = '{work_unit_id}'")
        )
        .await,
        1
    );
    assert_eq!(consumed_rework(&w).await, 9);
}

#[tokio::test]
async fn v197_human_correction_batch_round_nine_respects_budget_and_replays() {
    let (w, active, report, authority) = correction_fixture().await;
    seed_consumed_rework_through(&w, 8).await;
    set_rework_budget(&w, 8).await;
    let (input, work_unit_id) = correction_batch(
        &w,
        &active,
        &report,
        &authority,
        ReviewCorrectionBatchSource::HumanDecisionCorrect,
        &authority.decision_id,
        "head2-sha",
        &report.p1.id,
        "v197-human-nine",
    )
    .await;
    assert_eq!(input.batch.round, 9);
    let error = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input)
        .await
        .expect_err("the configured per-Task budget still rejects round nine");
    assert!(
        error
            .to_string()
            .contains("review.rework.round_budget_exhausted"),
        "{error}"
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_batch").await,
        0
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        0
    );
    assert_eq!(
        count(
            w.db.pool(),
            &format!("SELECT COUNT(*) FROM work_unit WHERE id = '{work_unit_id}'")
        )
        .await,
        0
    );
    assert_eq!(consumed_rework(&w).await, 8);

    set_rework_budget(&w, 9).await;
    let (mut input, work_unit_id) = correction_batch(
        &w,
        &active,
        &report,
        &authority,
        ReviewCorrectionBatchSource::HumanDecisionCorrect,
        &authority.decision_id,
        "head2-sha",
        &report.p1.id,
        "v197-human-nine",
    )
    .await;
    input.max_rework_rounds = 9;
    let first = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input.clone())
        .await
        .expect("exact Human round nine");
    assert_eq!(first.round, 9);
    let replay = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input)
        .await
        .expect("Human round nine replays");
    assert_eq!(first, replay);
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_batch").await,
        1
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        1
    );
    assert_eq!(
        count(
            w.db.pool(),
            &format!("SELECT COUNT(*) FROM work_unit WHERE id = '{work_unit_id}'")
        )
        .await,
        1
    );
    assert_eq!(consumed_rework(&w).await, 9);
}

#[tokio::test]
async fn v197_review_rework_round_storage_accepts_authorized_round_nine() {
    let (w, active, _report, _authority) = correction_fixture().await;
    let second = second_reported(&w).await;
    seed_consumed_rework_through(&w, 8).await;
    set_rework_budget(&w, 9).await;
    let now = now_rfc3339();
    let mut unit = activation(&w, &active.checkpoint, &active.integration, &[])
        .await
        .work_unit;
    unit.id = new_uuid_v4();
    unit.role = "implementer".to_owned();
    unit.requires_integration = true;
    unit.created_at = now.clone();
    let correction_id = unit.id.clone();
    let input = ApplyReviewCorrections {
        round: ReviewReworkRound {
            report_artifact_id: second.report_artifact.clone(),
            task_id: w.task.clone(),
            round: 9,
            request_id: None,
            created_by: ActorRef::Human(w.owner.clone()),
            idempotency_key: "v197-round-nine".to_owned(),
            created_at: now.clone(),
        },
        work_units: vec![unit],
        dependencies: Vec::new(),
        links: vec![ReviewCorrectionLink {
            correction_work_unit_id: correction_id,
            finding_id: second.p1.id.clone(),
            task_id: w.task.clone(),
            repo_id: w.repo.clone(),
            report_artifact_id: second.report_artifact.clone(),
            base_commit: "head2-sha".to_owned(),
            created_at: now,
        }],
        max_rework_rounds: 9,
        events: Vec::new(),
    };
    let first = ReviewLedgerRepo::apply_review_corrections(&w.db, input.clone())
        .await
        .expect("authorized review rework round nine");
    assert_eq!(first.round, 9);
    let replay = ReviewLedgerRepo::apply_review_corrections(&w.db, input)
        .await
        .expect("review rework round nine replays");
    assert_eq!(first, replay);
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM review_rework_round WHERE round = 9"
        )
        .await,
        1
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        1
    );
    assert_eq!(consumed_rework(&w).await, 9);
}

#[tokio::test]
async fn v197_migration_preserves_range_rounds_batches_links_and_guards() {
    let (w, active, report, authority) =
        correction_fixture_on(world_from_migrations(196).await, true).await;
    let (input, _work_unit_id) = correction_batch(
        &w,
        &active,
        &report,
        &authority,
        ReviewCorrectionBatchSource::HumanDecisionCorrect,
        &authority.decision_id,
        "head2-sha",
        &report.p1.id,
        "v197-preserved",
    )
    .await;
    let batch = ReviewLedgerRepo::apply_review_correction_batch(&w.db, input)
        .await
        .expect("batch exists before V197");
    let round_before: (String, i64, String) = sqlx::query_as(
        "SELECT report_artifact_id, round, idempotency_key FROM review_rework_round",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("round before V197");
    let batch_before: (String, i64, String, String) = sqlx::query_as(
        "SELECT id, round, source_kind, source_id FROM review_correction_batch WHERE id = ?",
    )
    .bind(&batch.id)
    .fetch_one(w.db.pool())
    .await
    .expect("batch before V197");
    let links_before = count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await;
    let work_units_before = count(w.db.pool(), "SELECT COUNT(*) FROM work_unit").await;

    run_migrations(w.db.pool()).await.expect("V197 applies");

    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM _migration WHERE version = 197"
        )
        .await,
        1
    );
    let round_after: (String, i64, String) = sqlx::query_as(
        "SELECT report_artifact_id, round, idempotency_key FROM review_rework_round",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("round after V197");
    assert_eq!(round_after, round_before);
    let batch_after: (String, i64, String, String) = sqlx::query_as(
        "SELECT id, round, source_kind, source_id FROM review_correction_batch WHERE id = ?",
    )
    .bind(&batch.id)
    .fetch_one(w.db.pool())
    .await
    .expect("batch after V197");
    assert_eq!(batch_after, batch_before);
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_correction_link").await,
        links_before
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM work_unit").await,
        work_units_before
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM pragma_foreign_key_check").await,
        0
    );
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(w.db.pool())
        .await
        .expect("integrity check");
    assert_eq!(integrity, "ok");

    let batch_guard: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master
         WHERE type = 'trigger' AND name = 'review_correction_batch_insert_guard'",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("batch guard survives");
    assert!(batch_guard.contains("review_range_correction_human_source_current"));
    assert!(batch_guard.contains("NEW.round >"));
    let round_guard: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master
         WHERE type = 'trigger' AND name = 'review_coordinated_rework_round_current_guard'",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("round guard survives");
    assert!(round_guard.contains("Coordinated range recovery"));
    let consumption_view: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master
         WHERE type = 'view' AND name = 'task_rework_consumption'",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("consumption view survives");
    assert!(consumption_view.contains("review_rework_round"));
    assert!(consumption_view.contains("review_correction_batch"));
    let coordination_view: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master
         WHERE type = 'view' AND name = 'task_review_coordination_source_current'",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("coordination source view survives");
    assert!(coordination_view.contains("review_rework_round"));
    let correction_source_guard: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master
         WHERE type = 'trigger' AND name = 'work_unit_range_correction_source_insert_guard'",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("correction source guard survives");
    assert!(correction_source_guard.contains("review_rework_round"));
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'idx_review_correction_batch_report'"
        )
        .await,
        1
    );
    let table_sqls: Vec<String> = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master
         WHERE type = 'table'
           AND name IN ('review_rework_round', 'review_correction_batch')",
    )
    .fetch_all(w.db.pool())
    .await
    .expect("widened tables");
    assert_eq!(table_sqls.len(), 2);
    for sql in table_sqls {
        assert!(
            sql.contains("round BETWEEN 1 AND 1000"),
            "unexpected table definition: {sql}"
        );
    }
    let parent: String = sqlx::query_scalar(
        "SELECT \"table\" FROM pragma_foreign_key_list('review_correction_link')
         WHERE \"from\" = 'report_artifact_id'",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("correction link foreign key");
    assert_eq!(parent, "review_rework_round");

    let round_update = sqlx::query("UPDATE review_rework_round SET round = 3")
        .execute(w.db.pool())
        .await;
    assert!(
        round_update.is_err(),
        "rework rounds remain immutable after V197"
    );
    let batch_update = sqlx::query("UPDATE review_correction_batch SET round = 3")
        .execute(w.db.pool())
        .await;
    assert!(
        batch_update.is_err(),
        "correction batches remain immutable after V197"
    );
    let batch_delete = sqlx::query("DELETE FROM review_correction_batch")
        .execute(w.db.pool())
        .await;
    assert!(
        batch_delete.is_err(),
        "correction batches remain preserved outside Project teardown"
    );
}

#[tokio::test]
async fn review_range_merge_readiness_fails_closed_without_exact_coverage() {
    let w = world().await;
    activated(&w).await;
    for table in ["gate_policy_revision", "gate_evaluation"] {
        drop_triggers(w.db.pool(), table, &[]).await;
    }
    let now = now_rfc3339();
    ok(
        w.db.pool(),
        "INSERT INTO gate (id, task_id, gate_kind, scope_kind, scope_id, created_at)
         VALUES ('gate-merge', ?, 'merge_readiness', 'task', ?, ?)",
        &[&w.task, &w.task, &now],
    )
    .await;
    let v4 = serde_json::json!({
        "schema_version": 4,
        "review_coverage": {"review_policy_revision": 1, "review_policy_digest": digest('a')}
    })
    .to_string();
    for (revision, schema, policy) in [("1", "1", "{}"), ("2", "4", v4.as_str())] {
        ok(
            w.db.pool(),
            "INSERT INTO gate_policy_revision (
                gate_id, revision, schema_version, policy_json, policy_digest, created_at
             ) VALUES ('gate-merge', CAST(? AS INTEGER), CAST(? AS INTEGER), ?, ?, ?)",
            &[
                revision,
                schema,
                policy,
                &digest(if revision == "1" { 'b' } else { 'd' }),
                &now,
            ],
        )
        .await;
        ok(
            w.db.pool(),
            "INSERT INTO gate_evaluation (
                id, gate_id, task_id, policy_revision, outcome, input_digest, result_json,
                evaluated_at
             ) VALUES ('evaluation-' || ?, 'gate-merge', ?, CAST(? AS INTEGER), 'satisfied', ?,
                       '{}', ?)",
            &[revision, &w.task, revision, &digest('c'), &now],
        )
        .await;
    }
    assert!(
        coverage_missing(&w, "evaluation-1").await,
        "a v1 policy never covers"
    );
    assert!(
        coverage_missing(&w, "evaluation-2").await,
        "a changed repository needs its coverage input"
    );
    let revision = coverage_revision(&w).await.to_string();
    let subject = serde_json::json!({
        "review_policy_revision": 1, "review_policy_digest": digest('a'),
        "snapshot_digest": digest('e')
    })
    .to_string();
    let insert = "INSERT INTO gate_evaluation_input (
            evaluation_id, task_id, ordinal, input_kind, input_id, input_version,
            input_digest, producer_ref, subject_json, status
         ) VALUES ('evaluation-2', ?, 0, 'review_coverage', ?, CAST(? AS INTEGER), ?, NULL, ?,
                   'satisfied')";
    assert_rejected(
        execute(
            w.db.pool(),
            insert,
            &[&w.task, &w.repo, "999", &digest('e'), &subject],
        )
        .await,
        "Gate input is missing, stale",
    );
    ok(
        w.db.pool(),
        insert,
        &[&w.task, &w.repo, &revision, &digest('e'), &subject],
    )
    .await;
    assert!(!coverage_missing(&w, "evaluation-2").await);
    let stale = "SELECT COUNT(*) FROM gate_evaluation_stale_input
                 WHERE evaluation_id = 'evaluation-2'";
    assert_eq!(count(w.db.pool(), stale).await, 0);
    ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(&w, Some(1), 'f'))
        .await
        .expect("policy changes");
    assert_eq!(count(w.db.pool(), stale).await, 1);
    assert!(coverage_missing(&w, "evaluation-2").await);
}

async fn coverage_missing(w: &World, evaluation_id: &str) -> bool {
    let rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM gate_evaluation_review_coverage_missing WHERE evaluation_id = ?",
    )
    .bind(evaluation_id)
    .fetch_one(w.db.pool())
    .await
    .expect("coverage view");
    rows > 0
}

async fn supersession_authority(w: &World) {
    let now = now_rfc3339();
    ensure_task_role(&w.db, &w.task, "coordinator").await;
    let coordinator_role: String =
        sqlx::query_scalar("SELECT id FROM task_role WHERE task_id = ? AND role = 'coordinator'")
            .bind(&w.task)
            .fetch_one(w.db.pool())
            .await
            .expect("coordinator role");
    ok(
        w.db.pool(),
        "UPDATE task_role_capability_configuration SET configuration_json = ?
         WHERE task_role_id = ?",
        &[
            r#"{"schema_version":1,"display_label":null,"capabilities":["orchestration"],"rework":null}"#,
            &coordinator_role,
        ],
    )
    .await;
    RoleMembershipRepo::add(
        &w.db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: coordinator_role.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: w.producer.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("coordinator membership");
    let envelope = serde_json::json!({
        "schema_version": 2,
        "orchestrator_reviews_findings": 1,
        "allow_repository_write": true,
    });
    ok(
        w.db.pool(),
        "UPDATE task_coordination SET mode = 'prepare_and_execute',
            coordinator_task_role_id = ?, coordinator_actor_kind = 'agent',
            coordinator_actor_id = ?, authorization_version = 1, team_digest = ?,
            envelope_json = ?, envelope_digest = ?, requested_by = ?,
            revoked_at = NULL, team_stale = 0 WHERE task_id = ?",
        &[
            &coordinator_role,
            &w.producer,
            &digest('t'),
            &envelope.to_string(),
            &digest('e'),
            &w.owner,
            &w.task,
        ],
    )
    .await;
    TaskLifecycleRepo::transition_task_dispatch(
        &w.db,
        TransitionTaskDispatch {
            task_id: w.task.clone(),
            operation: TaskDispatchOperation::Launch,
            state: TaskDispatchState::Running,
            expected_intent_version: 1,
            requested_by_kind: "human".to_owned(),
            requested_by_id: Some(w.owner.clone()),
            reason: Some("V196 supersession fixture".to_owned()),
            idempotency_key: format!("v196-launch-{}", w.task),
            request_digest: digest('l'),
            receipt_id: new_uuid_v4(),
            created_at: now,
        },
    )
    .await
    .expect("Task dispatch runs");
}

async fn insert_open_range_question(
    w: &World,
    report: &Reported,
    request_id: &str,
    decision_id: &str,
    human_finding_ids: &[&str],
    correct_finding_ids: &[&str],
    created_at: &str,
) {
    let now = now_rfc3339();
    let (report_digest, report_execution_id): (String, String) = sqlx::query_as(
        "SELECT report_digest, execution_id FROM review_range_report
         WHERE report_artifact_id = ? AND task_id = ?",
    )
    .bind(&report.report_artifact)
    .bind(&w.task)
    .fetch_one(w.db.pool())
    .await
    .expect("report source reads");
    let raised_by_execution_id: String = sqlx::query_scalar(
        "SELECT id FROM execution
         WHERE task_id = ? AND actor_kind = 'agent' AND actor_id = ?
         ORDER BY created_at, id LIMIT 1",
    )
    .bind(&w.task)
    .bind(&w.producer)
    .fetch_one(w.db.pool())
    .await
    .expect("coordinator execution reads");
    let task_version: i64 = sqlx::query_scalar("SELECT version FROM task WHERE id = ?")
        .bind(&w.task)
        .fetch_one(w.db.pool())
        .await
        .expect("Task version");
    let brief = serde_json::json!({
        "context": {
            "authorization_version": 1,
            "task_version": task_version,
            "team_digest": digest('t'),
            "envelope_digest": digest('e'),
            "review_report_artifact_id": report.report_artifact,
            "review_report_digest": report_digest,
        }
    })
    .to_string();
    ok(
        w.db.pool(),
        "INSERT INTO task_coordination_request (
            id, task_id, authorization_version, mode, brief_json, objective_digest,
            request_digest, idempotency_key, state, execution_id, version, created_at,
            updated_at, completed_at, kind, review_report_artifact_id,
            review_report_digest, review_producer_execution_id
         ) VALUES (?, ?, 1, 'prepare_and_execute', ?, ?, ?, ?, 'triaged', ?, 2, ?, ?, ?,
                   'review_findings', ?, ?, ?)",
        &[
            request_id,
            &w.task,
            &brief,
            &digest('o'),
            &digest('r'),
            &format!("v196-request-{request_id}"),
            &raised_by_execution_id,
            &now,
            &now,
            &now,
            &report.report_artifact,
            &report_digest,
            &report_execution_id,
        ],
    )
    .await;
    let mut human_finding_digests = serde_json::Map::new();
    for finding_id in human_finding_ids {
        let digest: String = sqlx::query_scalar(
            "SELECT digest FROM review_finding
             WHERE id = ? AND task_id = ? AND repo_id = ?",
        )
        .bind(finding_id)
        .bind(&w.task)
        .bind(&w.repo)
        .fetch_one(w.db.pool())
        .await
        .expect("Human finding digest reads");
        human_finding_digests.insert((*finding_id).to_owned(), serde_json::json!(digest));
    }
    let mut correct_finding_digests = serde_json::Map::new();
    for finding_id in correct_finding_ids {
        let digest: String = sqlx::query_scalar(
            "SELECT digest FROM review_finding
             WHERE id = ? AND task_id = ? AND repo_id = ?",
        )
        .bind(finding_id)
        .bind(&w.task)
        .bind(&w.repo)
        .fetch_one(w.db.pool())
        .await
        .expect("correct finding digest reads");
        correct_finding_digests.insert((*finding_id).to_owned(), serde_json::json!(digest));
    }
    let binding = serde_json::json!({
        "request_id": request_id,
        "request_kind": "review_findings",
        "authorization_version": 1,
        "source_subject": {
            "kind": "commit_range",
            "review_report_artifact_id": report.report_artifact,
            "report_digest": report_digest,
            "human_finding_ids": human_finding_ids,
            "human_finding_digests": human_finding_digests,
            "correct_finding_ids": correct_finding_ids,
            "correct_finding_digests": correct_finding_digests,
        }
    })
    .to_string();
    ok(
        w.db.pool(),
        "INSERT INTO human_decision_request (
            id, task_id, source_kind, source_id, raised_by_execution_id,
            authorization_version, question, options_json, recommended_option_id,
            recommendation_rationale, evidence_links_json, max_authority_effect,
            state, resume_binding_json, version, created_at, updated_at
         ) VALUES (?, ?, 'coordination_request', ?, ?, 1, 'Choose how to handle the range findings',
                   ?, NULL, NULL, '[]', 'none', 'open', ?, 1, ?, ?)",
        &[
            decision_id,
            &w.task,
            request_id,
            &raised_by_execution_id,
            V195_DECISION_OPTIONS,
            &binding,
            created_at,
            created_at,
        ],
    )
    .await;
}

async fn supersession_reports(w: &World) -> (Activated, Reported, Reported, Reported) {
    supersession_authority(w).await;
    let active = activated(w).await;
    let first = reported(w, &active).await;
    let second_integration = integrate(w, &active.producer_execution, "head2-sha").await;
    ok(
        w.db.pool(),
        "UPDATE work_unit_repository_integration
         SET started_at = '9998-01-01T00:00:00.000Z' WHERE id = ?",
        &[&second_integration],
    )
    .await;
    let second_checkpoint = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
        &w.db,
        queued(w, "head2-sha", ReviewCheckpointReason::Baseline),
    )
    .await
    .expect("second queued checkpoint");
    let second_input = activation(w, &second_checkpoint, &second_integration, &[]).await;
    let second_range = second_input.range.clone();
    let second_review_unit = second_input.work_unit.id.clone();
    let second_checkpoint = ReviewCheckpointRepo::activate_review_checkpoint(&w.db, second_input)
        .await
        .expect("second activation");
    let second = reported(
        w,
        &Activated {
            checkpoint: second_checkpoint,
            range: second_range,
            review_unit: second_review_unit,
            producer_execution: active.producer_execution.clone(),
            integration: second_integration,
        },
    )
    .await;

    let third_integration = integrate(w, &active.producer_execution, "head3-sha").await;
    ok(
        w.db.pool(),
        "UPDATE work_unit_repository_integration
         SET started_at = '9999-01-01T00:00:00.000Z' WHERE id = ?",
        &[&third_integration],
    )
    .await;
    let third_checkpoint = ReviewCheckpointRepo::upsert_queued_review_checkpoint(
        &w.db,
        queued(w, "head3-sha", ReviewCheckpointReason::Baseline),
    )
    .await
    .expect("third queued checkpoint");
    let third_input = activation(w, &third_checkpoint, &third_integration, &[]).await;
    let third_range = third_input.range.clone();
    let third_review_unit = third_input.work_unit.id.clone();
    let third_checkpoint = ReviewCheckpointRepo::activate_review_checkpoint(&w.db, third_input)
        .await
        .expect("third activation");
    let third = reported(
        w,
        &Activated {
            checkpoint: third_checkpoint,
            range: third_range,
            review_unit: third_review_unit,
            producer_execution: active.producer_execution.clone(),
            integration: third_integration,
        },
    )
    .await;
    (active, first, second, third)
}

#[tokio::test]
async fn successive_equivalent_range_questions_keep_one_current_and_record_history() {
    let w = world().await;
    let (active, first, second, third) = supersession_reports(&w).await;
    for table in ["task_coordination_request", "human_decision_request"] {
        drop_triggers(w.db.pool(), table, &[]).await;
    }
    let old_request = new_uuid_v4();
    let middle_request = new_uuid_v4();
    let current_request = new_uuid_v4();
    let old_decision = new_uuid_v4();
    let middle_decision = new_uuid_v4();
    let current_decision = new_uuid_v4();

    let mut correction_unit = activation(&w, &active.checkpoint, &active.integration, &[])
        .await
        .work_unit;
    correction_unit.id = new_uuid_v4();
    correction_unit.role = "implementer".to_owned();
    correction_unit.requires_integration = true;
    let correction_id = correction_unit.id.clone();
    ReviewLedgerRepo::apply_review_corrections(
        &w.db,
        ApplyReviewCorrections {
            round: ReviewReworkRound {
                report_artifact_id: first.report_artifact.clone(),
                task_id: w.task.clone(),
                round: 1,
                request_id: None,
                created_by: ActorRef::Human(w.owner.clone()),
                idempotency_key: "v196-old-correct".to_owned(),
                created_at: now_rfc3339(),
            },
            work_units: vec![correction_unit],
            dependencies: Vec::new(),
            links: vec![ReviewCorrectionLink {
                correction_work_unit_id: correction_id.clone(),
                finding_id: first.p1.id.clone(),
                task_id: w.task.clone(),
                repo_id: w.repo.clone(),
                report_artifact_id: first.report_artifact.clone(),
                base_commit: "head-sha".to_owned(),
                created_at: now_rfc3339(),
            }],
            max_rework_rounds: 1,
            events: Vec::new(),
        },
    )
    .await
    .expect("older correct work persists");

    insert_open_range_question(
        &w,
        &first,
        &old_request,
        &old_decision,
        &[&first.p0.id],
        &[&first.p1.id],
        "2026-01-01T00:00:00.000Z",
    )
    .await;
    insert_open_range_question(
        &w,
        &second,
        &middle_request,
        &middle_decision,
        &[&first.p0.id],
        &[],
        "2026-01-02T00:00:00.000Z",
    )
    .await;
    insert_open_range_question(
        &w,
        &third,
        &current_request,
        &current_decision,
        &[&first.p0.id],
        &[],
        "2026-01-03T00:00:00.000Z",
    )
    .await;

    let direct_receipt_id = new_uuid_v4();
    let direct = sqlx::query(
        "INSERT INTO range_human_decision_supersession (
            id, task_id, superseded_decision_id, superseded_decision_version,
            superseded_request_id, superseded_report_artifact_id, superseded_report_digest,
            replacement_decision_id, replacement_request_id, replacement_report_artifact_id,
            replacement_report_digest, authorization_version, task_version, team_digest,
            envelope_digest, review_policy_revision, review_policy_digest,
            repository_set_revision, repo_id,
            superseded_human_finding_ids_json, superseded_human_finding_digests_json,
            superseded_correct_finding_ids_json, superseded_correct_finding_digests_json,
            replacement_human_finding_ids_json, replacement_human_finding_digests_json,
            replacement_correct_finding_ids_json, replacement_correct_finding_digests_json,
            superseded_options_json, replacement_options_json, created_at)
         SELECT ?, old.task_id, old.id, old.version,
                old.source_id, oldreq.review_report_artifact_id, oldreq.review_report_digest,
                replacement.id, replacement.source_id, newreq.review_report_artifact_id,
                newreq.review_report_digest, old.authorization_version, task.version,
                scope.team_digest, scope.envelope_digest, scope.review_policy_revision,
                scope.review_policy_digest, oldrange.repository_set_revision, oldreport.repo_id,
                ?, ?, ?, ?, ?, ?, ?, ?, old.options_json, replacement.options_json, ?
         FROM human_decision_request old
         JOIN human_decision_request replacement
           ON replacement.id = ? AND replacement.task_id = old.task_id
         JOIN task_coordination_request oldreq
           ON oldreq.id = old.source_id AND oldreq.task_id = old.task_id
         JOIN task_coordination_request newreq
           ON newreq.id = replacement.source_id AND newreq.task_id = old.task_id
         JOIN review_range_report oldreport
           ON oldreport.report_artifact_id = oldreq.review_report_artifact_id
          AND oldreport.task_id = old.task_id
         JOIN review_range oldrange
           ON oldrange.id = oldreport.range_id AND oldrange.task_id = old.task_id
         JOIN task task ON task.id = old.task_id
         JOIN review_finding_hold_current_scope scope ON scope.task_id = old.task_id
         WHERE old.id = ?",
    )
    .bind(&direct_receipt_id)
    .bind(serde_json::to_string(&vec![first.p0.id.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![digest('z')]).unwrap())
    .bind(serde_json::to_string(&vec![first.p1.id.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![first.p1.digest.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![first.p0.id.clone(), first.p1.id.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![first.p0.digest.clone(), first.p1.digest.clone()]).unwrap())
    .bind("[]")
    .bind("[]")
    .bind(now_rfc3339())
    .bind(&current_decision)
    .bind(&old_decision)
    .execute(w.db.pool())
    .await;
    assert!(
        direct.is_err(),
        "the V196 guard rejects an alternate writer's malformed receipt"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM range_human_decision_supersession WHERE id = ?"
        )
        .bind(&direct_receipt_id)
        .fetch_one(w.db.pool())
        .await
        .expect("direct receipt count reads"),
        0
    );

    let reject = |superseded: &str, replacement: &str| crate::SupersedeRangeHumanDecision {
        superseded_decision_id: superseded.to_owned(),
        expected_version: 1,
        replacement_decision_id: replacement.to_owned(),
        receipt_id: new_uuid_v4(),
        superseded_at: now_rfc3339(),
    };
    let current_options: String =
        sqlx::query_scalar("SELECT options_json FROM human_decision_request WHERE id = ?")
            .bind(&current_decision)
            .fetch_one(w.db.pool())
            .await
            .expect("current options read");
    let mut changed_options: serde_json::Value =
        serde_json::from_str(&current_options).expect("options JSON");
    changed_options[0]["authority_effect"] = serde_json::json!("scope");
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET options_json = ? WHERE id = ?",
        &[&changed_options.to_string(), &current_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "changed option authority stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET options_json = ? WHERE id = ?",
        &[&current_options, &current_decision],
    )
    .await;

    let mut changed_consequence: serde_json::Value =
        serde_json::from_str(&current_options).expect("options JSON");
    changed_consequence[0]["consequence"] = serde_json::json!("changed consequence text");
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET options_json = ? WHERE id = ?",
        &[&changed_consequence.to_string(), &current_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "changed option consequence stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET options_json = ? WHERE id = ?",
        &[&current_options, &current_decision],
    )
    .await;

    let current_binding: String =
        sqlx::query_scalar("SELECT resume_binding_json FROM human_decision_request WHERE id = ?")
            .bind(&current_decision)
            .fetch_one(w.db.pool())
            .await
            .expect("current binding reads");
    let mut subset_binding: serde_json::Value =
        serde_json::from_str(&current_binding).expect("binding JSON");
    subset_binding["source_subject"]["human_finding_ids"] = serde_json::json!([]);
    subset_binding["source_subject"]["human_finding_digests"] = serde_json::json!({});
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET resume_binding_json = ? WHERE id = ?",
        &[&subset_binding.to_string(), &current_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a replacement that does not cover the old Human set stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET resume_binding_json = ? WHERE id = ?",
        &[&current_binding, &current_decision],
    )
    .await;

    let mut expanded_binding: serde_json::Value =
        serde_json::from_str(&current_binding).expect("binding JSON");
    expanded_binding["source_subject"]["human_finding_ids"] =
        serde_json::json!([first.p0.id.clone(), first.p1.id.clone()]);
    let mut expanded_digests = serde_json::Map::new();
    expanded_digests.insert(
        first.p0.id.clone(),
        serde_json::json!(first.p0.digest.clone()),
    );
    expanded_digests.insert(
        first.p1.id.clone(),
        serde_json::json!(first.p1.digest.clone()),
    );
    expanded_binding["source_subject"]["human_finding_digests"] =
        serde_json::Value::Object(expanded_digests);
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET resume_binding_json = ? WHERE id = ?",
        &[&expanded_binding.to_string(), &current_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "an expanded Human finding set stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET resume_binding_json = ? WHERE id = ?",
        &[&current_binding, &current_decision],
    )
    .await;

    let old_binding: String =
        sqlx::query_scalar("SELECT resume_binding_json FROM human_decision_request WHERE id = ?")
            .bind(&old_decision)
            .fetch_one(w.db.pool())
            .await
            .expect("old binding reads");
    let mut partial_binding: serde_json::Value =
        serde_json::from_str(&old_binding).expect("binding JSON");
    partial_binding["source_subject"]["human_finding_ids"] =
        serde_json::json!([first.p0.id.clone(), first.p1.id.clone()]);
    let mut partial_digests = serde_json::Map::new();
    partial_digests.insert(
        first.p0.id.clone(),
        serde_json::json!(first.p0.digest.clone()),
    );
    partial_digests.insert(
        first.p1.id.clone(),
        serde_json::json!(first.p1.digest.clone()),
    );
    partial_binding["source_subject"]["human_finding_digests"] =
        serde_json::Value::Object(partial_digests);
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET resume_binding_json = ? WHERE id = ?",
        &[&partial_binding.to_string(), &old_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a partially overlapping Human finding set stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET resume_binding_json = ? WHERE id = ?",
        &[&old_binding, &old_decision],
    )
    .await;

    let mut changed_digest_binding: serde_json::Value =
        serde_json::from_str(&current_binding).expect("binding JSON");
    changed_digest_binding["source_subject"]["human_finding_digests"][first.p0.id.as_str()] =
        serde_json::json!(digest('z'));
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET resume_binding_json = ? WHERE id = ?",
        &[&changed_digest_binding.to_string(), &current_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a changed Human finding digest stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET resume_binding_json = ? WHERE id = ?",
        &[&current_binding, &current_decision],
    )
    .await;

    ok(
        w.db.pool(),
        "UPDATE task_coordination SET team_digest = ? WHERE task_id = ?",
        &[&digest('z'), &w.task],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "changed team authority stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE task_coordination SET team_digest = ? WHERE task_id = ?",
        &[&digest('t'), &w.task],
    )
    .await;

    ok(
        w.db.pool(),
        "UPDATE task_coordination SET authorization_version = 2 WHERE task_id = ?",
        &[&w.task],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "changed authorization stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE task_coordination SET authorization_version = 1 WHERE task_id = ?",
        &[&w.task],
    )
    .await;

    ok(
        w.db.pool(),
        "UPDATE task_coordination SET envelope_digest = ? WHERE task_id = ?",
        &[&digest('z'), &w.task],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "changed envelope authority stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE task_coordination SET envelope_digest = ? WHERE task_id = ?",
        &[&digest('e'), &w.task],
    )
    .await;

    ok(
        w.db.pool(),
        "UPDATE work_unit SET status = 'cancelled', version = version + 1 WHERE id = ?",
        &[&correction_id],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a canceled correction WorkUnit is not proof that older correct work is handled"
    );
    // Restore only the isolated fixture for the remaining rejection cases.
    // Production terminal WorkUnits remain immutable.
    let terminal_guard: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type='trigger' AND name='work_unit_terminal_guard_update'",
    )
    .fetch_one(w.db.pool())
    .await
    .expect("terminal guard exists");
    ok(
        w.db.pool(),
        "DROP TRIGGER work_unit_terminal_guard_update",
        &[],
    )
    .await;
    ok(
        w.db.pool(),
        "UPDATE work_unit SET status = 'open', version = version + 1 WHERE id = ?",
        &[&correction_id],
    )
    .await;
    sqlx::raw_sql(&terminal_guard)
        .execute(w.db.pool())
        .await
        .expect("terminal guard is restored");

    drop_triggers(w.db.pool(), "task_repository_set_revision_repo", &[]).await;
    ok(
        w.db.pool(),
        "UPDATE task_repository_set_revision_repo SET role = 'context', position = 1
         WHERE task_id = ? AND revision = 1 AND repo_id = ?",
        &[&w.task, &w.repo],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a changed repository role stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE task_repository_set_revision_repo SET role = 'primary', position = 0
         WHERE task_id = ? AND revision = 1 AND repo_id = ?",
        &[&w.task, &w.repo],
    )
    .await;

    ReviewPolicyRepo::write_task_review_policy(&w.db, policy_write(&w, Some(1), 'b'))
        .await
        .expect("changed policy writes");
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a changed review policy stays distinct"
    );
    drop_triggers(w.db.pool(), "task_review_policy_revision", &[]).await;
    ok(
        w.db.pool(),
        "DELETE FROM task_review_policy_revision WHERE task_id = ? AND revision = 2",
        &[&w.task],
    )
    .await;
    ok(
        w.db.pool(),
        "UPDATE task_review_policy_revision
         SET state = 'current', superseded_at = NULL
         WHERE task_id = ? AND revision = 1",
        &[&w.task],
    )
    .await;

    let current_brief: String =
        sqlx::query_scalar("SELECT brief_json FROM task_coordination_request WHERE id = ?")
            .bind(&current_request)
            .fetch_one(w.db.pool())
            .await
            .expect("current brief reads");
    let mut changed_scope: serde_json::Value =
        serde_json::from_str(&current_brief).expect("brief JSON");
    changed_scope["context"]["task_version"] = serde_json::json!(999);
    ok(
        w.db.pool(),
        "UPDATE task_coordination_request SET brief_json = ? WHERE id = ?",
        &[&changed_scope.to_string(), &current_request],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a changed frozen scope stays distinct"
    );
    ok(
        w.db.pool(),
        "UPDATE task_coordination_request SET brief_json = ? WHERE id = ?",
        &[&current_brief, &current_request],
    )
    .await;

    let now = now_rfc3339();
    ok(
        w.db.pool(),
        "UPDATE human_decision_request
         SET state = 'answered', answered_by_user_id = ?, answered_option_id = 'keep_open',
             answered_at = ? WHERE id = ?",
        &[&w.owner, &now, &old_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "an answered decision is never superseded"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request
         SET state = 'open', answered_by_user_id = NULL, answered_option_id = NULL,
             answered_at = NULL WHERE id = ?",
        &[&old_decision],
    )
    .await;

    ok(
        w.db.pool(),
        "UPDATE human_decision_request
         SET state = 'answered', answered_by_user_id = ?, answered_option_id = 'keep_open',
             answered_at = ? WHERE id = ?",
        &[&w.owner, &now, &current_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a concurrently answered replacement is not supersession proof"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request
         SET state = 'open', answered_by_user_id = NULL, answered_option_id = NULL,
             answered_at = NULL WHERE id = ?",
        &[&current_decision],
    )
    .await;

    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET version = 2 WHERE id = ?",
        &[&old_decision],
    )
    .await;
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            reject(&old_decision, &current_decision),
            None,
        )
        .await
        .is_err(),
        "a stale expected decision version is rejected"
    );
    ok(
        w.db.pool(),
        "UPDATE human_decision_request SET version = 1 WHERE id = ?",
        &[&old_decision],
    )
    .await;
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM range_human_decision_supersession"
        )
        .await,
        0,
        "every rejected candidate writes no receipt"
    );

    let malformed_receipt_id = new_uuid_v4();
    let malformed = sqlx::query(
        "INSERT INTO range_human_decision_supersession (
            id, task_id, superseded_decision_id, superseded_decision_version,
            superseded_request_id, superseded_report_artifact_id,
            superseded_report_digest, replacement_decision_id,
            replacement_request_id, replacement_report_artifact_id,
            replacement_report_digest, authorization_version, task_version,
            team_digest, envelope_digest, review_policy_revision,
            review_policy_digest, repository_set_revision, repo_id,
            superseded_human_finding_ids_json,
            superseded_human_finding_digests_json,
            superseded_correct_finding_ids_json,
            superseded_correct_finding_digests_json,
            replacement_human_finding_ids_json,
            replacement_human_finding_digests_json,
            replacement_correct_finding_ids_json,
            replacement_correct_finding_digests_json,
            superseded_options_json, replacement_options_json, created_at
         )
         SELECT ?, old.task_id, old.id, old.version, old.source_id,
                oldreq.review_report_artifact_id, oldreq.review_report_digest,
                replacement.id, replacement.source_id,
                newreq.review_report_artifact_id, newreq.review_report_digest,
                old.authorization_version, task.version, scope.team_digest,
                scope.envelope_digest, scope.review_policy_revision,
                scope.review_policy_digest, oldrange.repository_set_revision,
                oldreport.repo_id, ?, ?, ?, ?, ?, ?, ?, ?, old.options_json,
                replacement.options_json, ?
         FROM human_decision_request old
         JOIN human_decision_request replacement
           ON replacement.id = ? AND replacement.task_id = old.task_id
         JOIN task_coordination_request oldreq
           ON oldreq.id = old.source_id AND oldreq.task_id = old.task_id
         JOIN task_coordination_request newreq
           ON newreq.id = replacement.source_id AND newreq.task_id = old.task_id
         JOIN review_range_report oldreport
           ON oldreport.report_artifact_id = oldreq.review_report_artifact_id
          AND oldreport.task_id = old.task_id
         JOIN review_range oldrange
           ON oldrange.id = oldreport.range_id AND oldrange.task_id = old.task_id
         JOIN review_finding_hold_current_scope scope ON scope.task_id = old.task_id
         JOIN task task ON task.id = old.task_id
         WHERE old.id = ?",
    )
    .bind(&malformed_receipt_id)
    .bind(serde_json::to_string(&vec![first.p0.id.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![first.p0.digest.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![first.p1.id.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![first.p1.digest.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![first.p0.id.clone(), first.p1.id.clone()]).unwrap())
    .bind(serde_json::to_string(&vec![first.p0.digest.clone(), first.p1.digest.clone()]).unwrap())
    .bind("[]")
    .bind("[]")
    .bind(now_rfc3339())
    .bind(&current_decision)
    .bind(&old_decision)
    .execute(w.db.pool())
    .await;
    assert!(
        malformed.is_err(),
        "an alternate writer cannot persist a receipt whose replacement set is not exact"
    );
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM range_human_decision_supersession"
        )
        .await,
        0,
        "the V196 guard rejects the malformed alternate receipt atomically"
    );

    let turns_before: i64 =
        sqlx::query_scalar("SELECT turn_count FROM task_coordination WHERE task_id = ?")
            .bind(&w.task)
            .fetch_one(w.db.pool())
            .await
            .expect("turn count");
    let work_units_before = count(w.db.pool(), "SELECT COUNT(*) FROM work_unit").await;
    let rounds_before = count(w.db.pool(), "SELECT COUNT(*) FROM review_rework_round").await;

    for (superseded, replacement) in [
        (&old_decision, &current_decision),
        (&middle_decision, &current_decision),
    ] {
        let write = HumanDecisionRepo::supersede_redundant_range_human_decision(
            &w.db,
            crate::SupersedeRangeHumanDecision {
                superseded_decision_id: superseded.clone(),
                expected_version: 1,
                replacement_decision_id: replacement.clone(),
                receipt_id: new_uuid_v4(),
                superseded_at: now_rfc3339(),
            },
            None,
        )
        .await
        .expect("redundant range question supersedes");
        assert_eq!(write.decision.state, crate::HumanDecisionState::Superseded);
        assert!(write.decision.answered_option_id.is_none());
        assert_eq!(
            write.receipt.replacement_decision_id.as_str(),
            replacement.as_str(),
            "receipt names the exact replacement"
        );
        assert_eq!(
            write.receipt.superseded_human_finding_ids_json,
            serde_json::to_string(&vec![first.p0.id.clone()]).unwrap()
        );
        assert_eq!(
            write.receipt.superseded_human_finding_digests_json,
            serde_json::to_string(&vec![first.p0.digest.clone()]).unwrap()
        );
    }
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM human_decision_request WHERE state = 'open'"
        )
        .await,
        1
    );
    let open_id: String =
        sqlx::query_scalar("SELECT id FROM human_decision_request WHERE state = 'open'")
            .fetch_one(w.db.pool())
            .await
            .expect("one current question");
    assert_eq!(open_id, current_decision);
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM range_human_decision_supersession"
        )
        .await,
        2
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM work_unit").await,
        work_units_before,
        "supersession creates no work"
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM review_rework_round").await,
        rounds_before,
        "supersession consumes no rework round"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT turn_count FROM task_coordination WHERE task_id = ?")
            .bind(&w.task)
            .fetch_one(w.db.pool())
            .await
            .expect("turn count rereads"),
        turns_before,
        "supersession is not a coordination turn"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM review_correction_link
             WHERE finding_id = ? AND correction_work_unit_id = ?"
        )
        .bind(&first.p1.id)
        .bind(&correction_id)
        .fetch_one(w.db.pool())
        .await
        .expect("older correct link reads"),
        1,
        "older correct work stays exactly linked"
    );
    let replayed = HumanDecisionRepo::supersede_redundant_range_human_decision(
        &w.db,
        crate::SupersedeRangeHumanDecision {
            superseded_decision_id: old_decision,
            expected_version: 2,
            replacement_decision_id: current_decision,
            receipt_id: new_uuid_v4(),
            superseded_at: now_rfc3339(),
        },
        None,
    )
    .await;
    assert!(
        replayed.is_err(),
        "answered/superseded history is immutable"
    );
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM range_human_decision_supersession"
        )
        .await,
        2,
        "a replay writes no second receipt"
    );
    ProjectRepo::delete(&w.db, &w.project, Some(&w.owner))
        .await
        .expect("authorized Project teardown removes supersession history");
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM range_human_decision_supersession"
        )
        .await,
        0
    );
    assert_eq!(
        count(w.db.pool(), "SELECT COUNT(*) FROM pragma_foreign_key_check").await,
        0,
        "supersession history leaves no dangling foreign keys"
    );
}

#[tokio::test]
async fn review_range_answered_current_question_retires_stale_equivalent_without_copying_answer() {
    let w = world().await;
    let (_, first, _, current) = supersession_reports(&w).await;
    for table in ["task_coordination_request", "human_decision_request"] {
        drop_triggers(w.db.pool(), table, &[]).await;
    }
    let old_request = new_uuid_v4();
    let current_request = new_uuid_v4();
    let old_decision = new_uuid_v4();
    let current_decision = new_uuid_v4();
    insert_open_range_question(
        &w,
        &first,
        &old_request,
        &old_decision,
        &[&first.p0.id],
        &[],
        "2026-01-01T00:00:00Z",
    )
    .await;
    sqlx::query("UPDATE task SET version=version+1 WHERE id=?")
        .bind(&w.task)
        .execute(w.db.pool())
        .await
        .unwrap();
    insert_open_range_question(
        &w,
        &current,
        &current_request,
        &current_decision,
        &[&first.p0.id],
        &[],
        "2026-01-02T00:00:00Z",
    )
    .await;
    let resume_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO task_coordination_request (
            id,task_id,authorization_version,mode,brief_json,objective_digest,
            request_digest,idempotency_key,state,version,created_at,updated_at,
            kind,source_subject_kind,source_subject_id,source_subject_digest,resumes_request_id
         ) SELECT ?,task_id,authorization_version,mode,brief_json,objective_digest,
                  request_digest,?,'requested',1,created_at,updated_at,
                  'human_decision_resume','human_decision',?,?,id
           FROM task_coordination_request WHERE id=?",
    )
    .bind(&resume_id)
    .bind(&resume_id)
    .bind(&old_decision)
    .bind(digest('h'))
    .bind(&current_request)
    .execute(w.db.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE human_decision_request SET state='answered',answered_option_id='correct',
         answered_by_user_id=?,answered_at=updated_at,resume_request_id=?,version=version+1
         WHERE id=?",
    )
    .bind(&w.owner)
    .bind(&resume_id)
    .bind(&current_decision)
    .execute(w.db.pool())
    .await
    .unwrap();
    let input = || crate::SupersedeRangeHumanDecision {
        superseded_decision_id: old_decision.clone(),
        expected_version: 1,
        replacement_decision_id: current_decision.clone(),
        receipt_id: new_uuid_v4(),
        superseded_at: now_rfc3339(),
    };
    assert!(
        HumanDecisionRepo::supersede_redundant_range_human_decision(&w.db, input(), None,)
            .await
            .is_err(),
        "an answer with another decision's resume is not a replacement"
    );
    sqlx::query("UPDATE task_coordination_request SET source_subject_id=? WHERE id=?")
        .bind(&current_decision)
        .bind(&resume_id)
        .execute(w.db.pool())
        .await
        .unwrap();
    HumanDecisionRepo::supersede_redundant_range_human_decision(&w.db, input(), None)
        .await
        .expect("exact answered replacement retires the stale version's question");
    let old: (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT state,answered_option_id,resume_request_id FROM human_decision_request WHERE id=?",
    )
    .bind(&old_decision)
    .fetch_one(w.db.pool())
    .await
    .unwrap();
    assert_eq!(old, ("superseded".to_owned(), None, None));
    let replacement: (String, String, String) = sqlx::query_as(
        "SELECT state,answered_option_id,resume_request_id FROM human_decision_request WHERE id=?",
    )
    .bind(&current_decision)
    .fetch_one(w.db.pool())
    .await
    .unwrap();
    assert_eq!(
        replacement,
        ("answered".to_owned(), "correct".to_owned(), resume_id)
    );
    assert_eq!(
        count(
            w.db.pool(),
            "SELECT COUNT(*) FROM range_human_decision_supersession"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn review_range_human_context_is_pinned_at_activation_and_never_retrofitted() {
    async fn context(w: &World, revision: i64) {
        sqlx::query("INSERT INTO task_review_context(task_id,revision,content_json,media_checksums_json,content_digest,created_by,created_at,idempotency_key,request_digest) VALUES(?,?,'[]','{}',?,?,?,?,?)")
            .bind(&w.task).bind(revision).bind(digest('c')).bind(&w.owner).bind(now_rfc3339()).bind(format!("context-{revision}")).bind(digest('d')).execute(w.db.pool()).await.expect("Human context revision");
    }
    let historical = world().await;
    let original = activated(&historical).await;
    context(&historical, 1).await;
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM review_work_unit_context WHERE work_unit_id=?")
            .bind(&original.review_unit)
            .fetch_one(historical.db.pool())
            .await
            .unwrap();
    assert_eq!(count, 0, "new evidence cannot rewrite an existing reviewer");

    let current = world().await;
    context(&current, 1).await;
    let review = activated(&current).await;
    context(&current, 2).await;
    let pinned: i64 =
        sqlx::query_scalar("SELECT revision FROM review_work_unit_context WHERE work_unit_id=?")
            .bind(&review.review_unit)
            .fetch_one(current.db.pool())
            .await
            .unwrap();
    assert_eq!(
        pinned, 1,
        "the activation transaction pins the exact prior revision"
    );
    let changed =
        sqlx::query("UPDATE review_work_unit_context SET revision=2 WHERE work_unit_id=?")
            .bind(&review.review_unit)
            .execute(current.db.pool())
            .await;
    assert!(changed.is_err());
    let changed = sqlx::query("DELETE FROM task_review_context WHERE task_id=?")
        .bind(&current.task)
        .execute(current.db.pool())
        .await;
    assert!(changed.is_err());
    ProjectRepo::delete(&current.db, &current.project, None)
        .await
        .expect("bounded Project teardown removes immutable leaves in dependency order");
}

#[tokio::test]
async fn current_range_triage_excludes_historical_heads_after_reauthorization() {
    let w = world().await;
    let (_, first, _, current) = supersession_reports(&w).await;
    sqlx::query(
        "UPDATE execution SET status = 'completed' WHERE id IN
         (SELECT execution_id FROM review_range_report WHERE task_id = ?)",
    )
    .bind(&w.task)
    .execute(w.db.pool())
    .await
    .unwrap();
    for (report, expected) in [(&first, 0_i64), (&current, 1_i64)] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM task_review_coordination_source_current WHERE report_id = ?",
        )
        .bind(&report.report_artifact)
        .fetch_one(w.db.pool())
        .await
        .unwrap();
        assert_eq!(
            count, expected,
            "only the current reviewed integration can be triaged"
        );
    }
}

#[tokio::test]
async fn obsolete_range_question_retains_unresolved_question_and_never_copies_answer() {
    let w = world().await;
    let (active, first, _, current) = supersession_reports(&w).await;
    for table in [
        "task_coordination_request",
        "human_decision_request",
        "review_finding_resolution",
    ] {
        drop_triggers(w.db.pool(), table, &[]).await;
    }
    let old_request = new_uuid_v4();
    let current_request = new_uuid_v4();
    let old_decision = new_uuid_v4();
    let current_decision = new_uuid_v4();
    // The historical question was created AFTER the current question.
    insert_open_range_question(
        &w,
        &current,
        &current_request,
        &current_decision,
        &[&first.p1.id],
        &[],
        "2026-01-01T00:00:00Z",
    )
    .await;
    insert_open_range_question(
        &w,
        &first,
        &old_request,
        &old_decision,
        &[&first.p0.id, &first.p1.id],
        &[],
        "2026-01-02T00:00:00Z",
    )
    .await;
    assert!(
        matches!(
            HumanDecisionRepo::supersede_obsolete_range_decision(
                &w.db,
                &old_decision,
                1,
                &now_rfc3339(),
                None
            )
            .await,
            Err(DbError::VersionConflict)
        ),
        "an unresolved finding with no retained question prevents retirement"
    );
    sqlx::query(
        "INSERT INTO review_finding_resolution
         (id,finding_id,task_id,repo_id,outcome,anchor_commit,report_artifact_id,evidence,actor_kind,actor_id,created_at)
         VALUES (?,?,?,?,'fixed','head3-sha',?,'independent current-head evidence','agent',?,?)",
    )
    .bind(new_uuid_v4()).bind(&first.p0.id).bind(&w.task).bind(&w.repo)
    .bind(&current.report_artifact).bind(&w.reviewer).bind(now_rfc3339())
    .execute(w.db.pool()).await.unwrap();
    // Later accepted work moves HEAD before reconciliation. This must not
    // erase independent resolutions or revive the historical Human question.
    let later = integrate(&w, &active.producer_execution, "head4-sha").await;
    ok(
        w.db.pool(),
        "UPDATE work_unit_repository_integration SET started_at = '9999-12-01T00:00:00Z' WHERE id = ?",
        &[&later],
    )
    .await;
    assert_eq!(
        source_view_count(
            &w,
            "review_range_correction_request_current",
            &current_request,
        )
        .await,
        0
    );
    let write = HumanDecisionRepo::supersede_obsolete_range_decision(
        &w.db,
        &old_decision,
        1,
        &now_rfc3339(),
        Some(event(&w.task, &w.owner, &old_decision)),
    )
    .await
    .unwrap();
    assert_eq!(write.decision.state, crate::HumanDecisionState::Superseded);
    assert!(write.decision.answered_at.is_none());
    assert!(write.event.is_some());
    let retained = HumanDecisionRepo::get_human_decision_request(&w.db, &current_decision)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retained.state, crate::HumanDecisionState::Open);
    assert!(retained.answer_note.is_none());
    assert!(retained.resume_request_id.is_none());
    assert!(
        HumanDecisionRepo::supersede_obsolete_range_decision(
            &w.db,
            &current_decision,
            1,
            &now_rfc3339(),
            None,
        )
        .await
        .is_err(),
        "the current unanswered question is never retired"
    );
    assert!(
        HumanDecisionRepo::supersede_obsolete_range_decision(
            &w.db,
            &old_decision,
            1,
            &now_rfc3339(),
            None,
        )
        .await
        .is_err(),
        "replay cannot close or answer another question"
    );
}
