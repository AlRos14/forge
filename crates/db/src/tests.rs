use crate::{
    create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations, run_migrations_from,
    validate_uuid_v4, ActorKind, AgentListQuery, AgentProfileRepo, AgentRepo, AgentStatus,
    AgentTaskListQuery, ClaimDomainEvents, ClaimOrchestratorWake, CompleteDomainEvent,
    CoordinationMode, CreateAgent, CreateAgentIdentity, CreateAgentProfile, CreateDomainEvent,
    CreateEvidence, CreateExecution, CreateOrchestratorWake, CreateProject, CreateProjectMember,
    CreateProviderAuthorizationOperation, CreateRepo, CreateRoleMembership, CreateSkill,
    CreateTask, CreateTaskRepositoryContextSnapshot, CreateTaskRole, CreateTerminalSession,
    CreateValidationRun, CreateValidationRunArtifact, CreateWorkUnitExecution,
    CreateWorkUnitWorkspace, CreateWorkspace, CreateWorkspaceGroup, CreateWorkspaceLease,
    CredentialHandleRepo, DaemonRepo, DaemonStatus, DbError, DomainEventRepo, ExecutionRepo,
    ExecutionStatus, FinishValidationRun, NotificationListQuery, NotificationRepo,
    OrchestratorWakeRepo, PageRequest, ProjectMemberRepo, ProjectRepo, ProviderAuthorizationRepo,
    RepoRepo, ReserveOrchestratorAction, RoleMembershipRepo, RoleMembershipStatus,
    SelectAgentProfile, SkillRepo, SortBy, SortOrder, SqliteDb, Task, TaskDependencyRepo,
    TaskLifecycleRepo, TaskListQuery, TaskRepo, TaskRepositoryRole, TaskRepositorySetRepo,
    TaskRepositoryWrite, TaskRoleRepo, TerminalSessionRepo, TerminalSessionStatus, UpdateAgent,
    UpdateDaemonReport, UpdateExecution, UpdateProject, UpdateProviderAuthorizationOperation,
    UpdateRepo, UpdateRoleMembership, UpdateSkill, UpdateTask, UpdateTaskRole,
    UpdateTerminalSessionStatus, UpsertDaemon, ValidationRunRepo, ValidationRunStatus, WorkMode,
    WorkUnitExecutionRepo, WorkUnitWorkspaceRepo, WorkspaceLeaseRepo, WorkspaceRepo,
    WorkspaceStatus,
};
use crate::{RefreshToken, RefreshTokenRepo, User, UserRepo};
use sha2::Digest as _;
use sqlx::Row;
use std::{fs, path::Path};

fn copy_migrations_through(limit: i64, destination: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    for entry in fs::read_dir(source).expect("migration directory") {
        let path = entry.expect("migration entry").path();
        let Some(stem) = path.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some((version, _)) = stem.split_once("__") else {
            continue;
        };
        let version = version
            .strip_prefix('V')
            .expect("migration prefix")
            .parse::<i64>()
            .expect("migration version");
        if version <= limit {
            fs::copy(&path, destination.join(path.file_name().expect("filename")))
                .expect("migration copied");
        }
    }
}

fn page(limit: i64) -> PageRequest {
    PageRequest {
        cursor: None,
        limit,
        include_total: true,
        sort_by: SortBy::CreatedAt,
        sort_order: SortOrder::Asc,
    }
}

async fn sqlite_db() -> SqliteDb {
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations(&pool).await.expect("migrations run");
    SqliteDb::new(pool)
}

#[tokio::test]
async fn profile_publication_and_selection_are_atomic_on_version_conflict() {
    let db = sqlite_db().await;
    let owner = seed_user(&db).await;
    let now = now_rfc3339();
    let identity_id = new_uuid_v4();
    let initial_profile_id = new_uuid_v4();
    let profile = |id: String| CreateAgentProfile {
        id,
        identity_id: identity_id.clone(),
        backend_kind: "native".to_owned(),
        executor_type: "embedded".to_owned(),
        provider: Some("openai".to_owned()),
        model: Some("gpt-test".to_owned()),
        reasoning_effort: None,
        permission_policy: Some("scoped_proposals".to_owned()),
        prompt_template: None,
        capabilities_json: "{}".to_owned(),
        tool_policy_json: "{}".to_owned(),
        config_json: "{}".to_owned(),
        credential_ref: None,
        daemon_id: None,
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    let agent = AgentRepo::create_identity_with_profile(
        &db,
        CreateAgentIdentity {
            id: identity_id.clone(),
            name: "Atomic identity".to_owned(),
            description: None,
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: Some(now.clone()),
            is_default: false,
            paused: false,
            owner_id: Some(owner),
            visibility: "account".to_owned(),
            account_permission_ceiling: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        profile(initial_profile_id.clone()),
    )
    .await
    .expect("identity creates");

    let stale_profile_id = new_uuid_v4();
    let error = AgentProfileRepo::create_and_select_profile(
        &db,
        profile(stale_profile_id.clone()),
        SelectAgentProfile {
            identity_id: identity_id.clone(),
            profile_id: stale_profile_id.clone(),
            expected_version: agent.version - 1,
            updated_at: now.clone(),
        },
    )
    .await
    .expect_err("stale publication conflicts");
    assert!(matches!(error, DbError::VersionConflict));
    assert!(
        AgentProfileRepo::get_profile(&db, &stale_profile_id)
            .await
            .expect("profile lookup succeeds")
            .is_none(),
        "the profile insert must roll back with the selection conflict"
    );

    let current = AgentRepo::get_by_id(&db, &identity_id)
        .await
        .expect("identity lookup succeeds")
        .expect("identity exists");
    assert_eq!(current.profile_id, initial_profile_id);

    let next_profile_id = new_uuid_v4();
    let (published, selected) = AgentProfileRepo::create_and_select_profile(
        &db,
        profile(next_profile_id.clone()),
        SelectAgentProfile {
            identity_id,
            profile_id: next_profile_id.clone(),
            expected_version: current.version,
            updated_at: now,
        },
    )
    .await
    .expect("current publication succeeds");
    assert_eq!(published.id, next_profile_id);
    assert_eq!(selected.profile_id, published.id);

    let historical_rows = AgentRepo::list(
        &db,
        AgentListQuery {
            status: None,
            executor_type: None,
            capabilities: Vec::new(),
            harness_only: false,
            page: page(10),
        },
    )
    .await
    .expect("historical roster loads");
    assert_eq!(historical_rows.items.len(), 1);
    let current_harness_rows = AgentRepo::list(
        &db,
        AgentListQuery {
            status: None,
            executor_type: None,
            capabilities: Vec::new(),
            harness_only: true,
            page: page(10),
        },
    )
    .await
    .expect("harness roster loads");
    assert!(current_harness_rows.items.is_empty());
    assert_eq!(current_harness_rows.total_count, Some(0));
}

#[tokio::test]
async fn provider_authorization_operations_are_owner_scoped_and_versioned() {
    let db = sqlite_db().await;
    let owner = seed_user(&db).await;
    let other = seed_user(&db).await;
    let now = now_rfc3339();
    let id = new_uuid_v4();
    let created = ProviderAuthorizationRepo::create_provider_authorization(
        &db,
        CreateProviderAuthorizationOperation {
            id: id.clone(),
            owner_user_id: owner.clone(),
            provider: "openai".to_owned(),
            method: "browser_oauth".to_owned(),
            status: "awaiting_browser".to_owned(),
            authorization_url: Some("https://auth.openai.com/oauth/authorize".to_owned()),
            user_code: None,
            redirect_origin: "http://localhost:5173".to_owned(),
            callback_state_hash: Some("state-hash".to_owned()),
            request_json: "{}".to_owned(),
            poll_interval_seconds: 5,
            expires_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("authorization creates");
    assert_eq!(created.version, 1);
    assert!(
        ProviderAuthorizationRepo::get_provider_authorization(&db, &id, &other)
            .await
            .expect("other-owner lookup succeeds")
            .is_none()
    );
    let updated = ProviderAuthorizationRepo::update_provider_authorization(
        &db,
        UpdateProviderAuthorizationOperation {
            id: id.clone(),
            expected_version: 1,
            status: "exchanging".to_owned(),
            authorization_url: created.authorization_url,
            user_code: None,
            poll_interval_seconds: 5,
            profile_id: None,
            credential_handle_id: None,
            error_code: None,
            error_message: None,
            updated_at: now.clone(),
            completed_at: None,
        },
    )
    .await
    .expect("authorization advances");
    assert_eq!(updated.version, 2);
    let conflict = ProviderAuthorizationRepo::update_provider_authorization(
        &db,
        UpdateProviderAuthorizationOperation {
            id,
            expected_version: 1,
            status: "cancelled".to_owned(),
            authorization_url: None,
            user_code: None,
            poll_interval_seconds: 5,
            profile_id: None,
            credential_handle_id: None,
            error_code: None,
            error_message: None,
            updated_at: now.clone(),
            completed_at: Some(now),
        },
    )
    .await;
    assert!(matches!(conflict, Err(DbError::VersionConflict)));
}

#[tokio::test]
async fn provider_credential_migration_preserves_legacy_handle_defaults() {
    let db = sqlite_db().await;
    let owner = seed_user(&db).await;
    let now = now_rfc3339();
    let id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO credential_handle (
            id, owner_user_id, provider, label, status, created_at, updated_at
         ) VALUES (?, ?, 'openai', 'Legacy key', 'configured', ?, ?)",
    )
    .bind(&id)
    .bind(&owner)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("legacy-shaped handle inserts");
    let handle = CredentialHandleRepo::get_credential_handle(&db, &id)
        .await
        .expect("handle reads")
        .expect("handle exists");
    assert_eq!(handle.credential_method, "api_key");
    assert_eq!(handle.metadata_json, "{}");
    assert_eq!(handle.version, 1);
}

#[tokio::test]
async fn cli_agent_creation_gets_scope_bounded_permission_layers() {
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations(&pool).await.expect("migrations run");
    let db = SqliteDb::new(pool.clone());
    let now = now_rfc3339();
    let agent = AgentRepo::create(
        &db,
        CreateAgent {
            id: new_uuid_v4(),
            name: "Smith chat agent".to_owned(),
            description: None,
            executor_type: "smith".to_owned(),
            model: Some("gpt-5.6-luna".to_owned()),
            reasoning_effort: Some("max".to_owned()),
            permission_policy: None,
            prompt_template: None,
            capabilities_json: "[]".to_owned(),
            config_json: r#"{"profile":"luna"}"#.to_owned(),
            credential_ref: None,
            daemon_id: None,
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: Some(now.clone()),
            is_default: false,
            paused: false,
            owner_id: Some("account-1".to_owned()),
            visibility: "account".to_owned(),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("CLI agent creates");

    let identity_ceiling: String =
        sqlx::query_scalar("SELECT account_permission_ceiling FROM agent_identity WHERE id = ?")
            .bind(&agent.id)
            .fetch_one(&pool)
            .await
            .expect("identity permission ceiling reads");

    for layer in [&identity_ceiling, &agent.tool_policy_json] {
        let value: serde_json::Value = serde_json::from_str(layer).expect("permission JSON");
        let permissions = value["permissions"].as_array().expect("permission array");
        assert!(permissions.iter().any(|value| value == "propose_task"));
        assert!(permissions.iter().any(|value| value == "task_write"));
        assert!(!permissions.iter().any(|value| value == "approve_actions"));
        for retired in [
            "read_agent_chat",
            "read_memory",
            "propose_discovery",
            "propose_project",
            "propose_handoff",
            "propose_message",
            "propose_review",
            "propose_commitment",
            "propose_memory",
            "propose_decision",
            "propose_session",
        ] {
            assert!(!permissions.iter().any(|value| value == retired));
        }
    }
}

async fn seed_daemon(db: &SqliteDb) -> String {
    let now = now_rfc3339();
    let daemon_id = new_uuid_v4();
    DaemonRepo::upsert_by_machine_id(
        db,
        UpsertDaemon {
            id: daemon_id.clone(),
            machine_id: format!("machine-{daemon_id}"),
            hostname: "test-host".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            agent_version: None,
            labels_json: "{}".to_owned(),
            status: DaemonStatus::Online,
            registration_token_hash: None,
            owner_id: None,
            visibility: "global".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("daemon creates");
    daemon_id
}

async fn seed_project_repo_agent(db: &SqliteDb) -> (String, String, String) {
    seed_project_repo_agent_with_owner(db, None).await
}

async fn seed_authorized_project_repo_agent(db: &SqliteDb) -> (String, String, String) {
    let owner_id = seed_user(db).await;
    seed_project_repo_agent_with_owner(db, Some(owner_id)).await
}

async fn seed_project_repo_agent_with_owner(
    db: &SqliteDb,
    owner_id: Option<String>,
) -> (String, String, String) {
    let now = now_rfc3339();
    let project_id = new_uuid_v4();
    let repo_id = new_uuid_v4();
    let agent_id = new_uuid_v4();
    let daemon_id = if let Some(owner_id) = owner_id.as_deref() {
        seed_owned_daemon(db, owner_id).await
    } else {
        seed_daemon(db).await
    };

    let has_role_defaults: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master
         WHERE type = 'table' AND name = 'project_task_role_defaults')",
    )
    .fetch_one(db.pool())
    .await
    .expect("Project role-defaults table lookup");
    if has_role_defaults {
        ProjectRepo::create(
            db,
            CreateProject {
                id: project_id.clone(),
                name: "Forge".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: owner_id.clone(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("project creates");
    } else {
        sqlx::query(
            "INSERT INTO project (
                id, name, settings, primary_repo_id, owner_id,
                project_hooks_json, project_work_epoch, version, created_at, updated_at
             ) VALUES (?, 'Forge', '{}', NULL, ?, '[]', 0, 1, ?, ?)",
        )
        .bind(&project_id)
        .bind(owner_id.as_deref())
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("pre-cutover project creates");
    }
    RepoRepo::create(
        db,
        CreateRepo {
            id: repo_id.clone(),
            project_id: project_id.clone(),
            name: "forge".to_owned(),
            remote_url: "https://example.com/forge.git".to_owned(),
            local_path: Some("/tmp/forge-test-repo".to_owned()),
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("repo creates");
    ProjectRepo::update(
        db,
        UpdateProject {
            id: project_id.clone(),
            name: None,
            settings: None,
            primary_repo_id: Some(Some(repo_id.clone())),
            paused_at: None,
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("project primary repo updates");
    AgentRepo::create(
        db,
        CreateAgent {
            id: agent_id.clone(),
            name: "shell".to_owned(),
            description: None,
            executor_type: "shell".to_owned(),
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            capabilities_json: r#"["rust"]"#.to_owned(),
            config_json: "{}".to_owned(),
            credential_ref: None,
            daemon_id: Some(daemon_id),
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id: owner_id.clone(),
            visibility: if owner_id.is_some() {
                "account".to_owned()
            } else {
                "global".to_owned()
            },
            prompt_template: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("agent creates");

    (project_id, repo_id, agent_id)
}

async fn seed_owned_daemon(db: &SqliteDb, owner_id: &str) -> String {
    let now = now_rfc3339();
    let daemon_id = new_uuid_v4();
    DaemonRepo::upsert_by_machine_id(
        db,
        UpsertDaemon {
            id: daemon_id.clone(),
            machine_id: format!("machine-{daemon_id}"),
            hostname: "test-host".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            agent_version: None,
            labels_json: "{}".to_owned(),
            status: DaemonStatus::Online,
            registration_token_hash: Some("fixture-registration-token-hash".to_owned()),
            owner_id: Some(owner_id.to_owned()),
            visibility: "account".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("owned daemon creates");
    DaemonRepo::update_report(
        db,
        UpdateDaemonReport {
            id: daemon_id.clone(),
            last_report_at: now.clone(),
            status: DaemonStatus::Online,
            detected_clis_json: r#"[{"kind":"shell","availability":"authenticated"}]"#.to_owned(),
            labels_json: None,
            updated_at: now,
        },
    )
    .await
    .expect("owned daemon reports authenticated shell");
    daemon_id
}

async fn seed_project(db: &SqliteDb, name: &str, owner_id: Option<String>) -> String {
    let now = now_rfc3339();
    let project_id = new_uuid_v4();
    ProjectRepo::create(
        db,
        CreateProject {
            id: project_id.clone(),
            name: name.to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("project creates");
    project_id
}

async fn seed_agent(
    db: &SqliteDb,
    name: &str,
    visibility: &str,
    owner_id: Option<String>,
) -> String {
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
            daemon_id: None,
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id,
            visibility: visibility.to_owned(),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("agent creates");
    agent_id
}

#[tokio::test]
async fn test_list_agents_eligible_for_project_uses_generic_identity_rules() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let u1_id = seed_user(&db).await;
    let u2_id = seed_user(&db).await;
    let global_agent_id = seed_agent(&db, "global agent", "global", None).await;
    let u1_agent_id = seed_agent(&db, "u1 account agent", "account", Some(u1_id.clone())).await;
    let u2_agent_id = seed_agent(&db, "u2 account agent", "account", Some(u2_id.clone())).await;
    let project_id = seed_project(&db, "Usable agents", Some(u1_id.clone())).await;

    ProjectMemberRepo::add_member(
        &db,
        CreateProjectMember {
            id: new_uuid_v4(),
            project_id: project_id.clone(),
            user_id: u2_id.clone(),
            role: "member".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("u2 project member creates");

    let usable = SqliteDb::list_agents_eligible_for_project(&db, &project_id)
        .await
        .expect("eligible agents list");
    assert!(usable
        .iter()
        .any(|agent| agent.id.as_str() == global_agent_id.as_str()));
    assert!(usable
        .iter()
        .any(|agent| agent.id.as_str() == u1_agent_id.as_str()));
    assert!(
        usable
            .iter()
            .any(|agent| agent.id.as_str() == u2_agent_id.as_str()),
        "an Agent owned by a Project member is eligible without a Project Agent binding"
    );
}

async fn seed_task(
    db: &SqliteDb,
    project_id: &str,
    repo_id: &str,
    agent_id: Option<&str>,
    status: String,
    title: &str,
) -> String {
    let now = now_rfc3339();
    let task_id = new_uuid_v4();
    TaskRepo::create(
        db,
        CreateTask {
            id: task_id.clone(),
            project_id: project_id.to_owned(),
            repo_id: Some(repo_id.to_owned()),
            repositories: Vec::new(),
            parent_task_id: None,
            subtask_order: None,
            title: title.to_owned(),
            description: None,
            lifecycle_state: match status.as_str() {
                "backlog" => crate::TaskLifecycleState::Backlog,
                "todo" | "ready" => crate::TaskLifecycleState::Ready,
                "planning" | "in_progress" | "working" => crate::TaskLifecycleState::Active,
                "blocked" | "review" | "merge_failed" | "merging" => {
                    crate::TaskLifecycleState::Blocked
                }
                "done" => crate::TaskLifecycleState::Done,
                "cancelled" => crate::TaskLifecycleState::Cancelled,
                other => panic!("unsupported lifecycle test state: {other}"),
            },
            is_automation: false,
            priority: 0,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("task creates");
    if let Some(agent_id) = agent_id {
        let task_role_id = new_uuid_v4();
        TaskRoleRepo::create(
            db,
            CreateTaskRole {
                id: task_role_id.clone(),
                task_id: task_id.clone(),
                role: "implementer".to_owned(),
                coordination_mode: None,
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("TaskRole creates");
        RoleMembershipRepo::add(
            db,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id,
                actor_kind: ActorKind::Agent,
                actor_id: agent_id.to_owned(),
                status: RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("role membership creates");
    }
    task_id
}

struct MultiRepoFixture {
    project_id: String,
    task_id: String,
    primary_repo_id: String,
    affected_repo_id: String,
    context_repo_id: Option<String>,
    agent_id: String,
}

async fn add_task_repository(
    db: &SqliteDb,
    project_id: &str,
    task_id: &str,
    role: TaskRepositoryRole,
    name: &str,
) -> String {
    let now = now_rfc3339();
    let repo_id = new_uuid_v4();
    RepoRepo::create(
        db,
        CreateRepo {
            id: repo_id.clone(),
            project_id: project_id.to_owned(),
            name: name.to_owned(),
            remote_url: format!("https://example.com/{name}.git"),
            local_path: Some(format!("/tmp/{name}")),
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("additional repository creates");
    let current_repository_set = TaskRepositorySetRepo::get_current(db, task_id)
        .await
        .expect("current Task repository revision loads")
        .expect("Task repository revision exists");
    let mut repository_writes = current_repository_set
        .repositories
        .into_iter()
        .map(|repository| TaskRepositoryWrite {
            repo_id: repository.repo_id,
            role: repository.role,
        })
        .collect::<Vec<_>>();
    repository_writes.push(TaskRepositoryWrite {
        repo_id: repo_id.clone(),
        role,
    });
    replace_test_task_repositories(db, task_id, &repository_writes).await;
    repo_id
}

async fn replace_test_task_repositories(
    db: &SqliteDb,
    task_id: &str,
    repositories: &[TaskRepositoryWrite],
) -> crate::Task {
    let current_repository_set = TaskRepositorySetRepo::get_current(db, task_id)
        .await
        .expect("current Task repository revision loads")
        .expect("Task repository revision exists");
    let task = TaskRepo::get_by_id(db, task_id, true)
        .await
        .expect("Task lookup")
        .expect("Task exists");
    let updated_at = now_rfc3339();
    let mut tx = db
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .expect("Task repository transaction begins");
    let task = TaskRepo::replace_repositories_in_tx(
        db,
        &mut tx,
        task_id,
        task.version,
        repositories,
        &updated_at,
    )
    .await
    .expect("Task repository catalog and primary update");
    TaskRepositorySetRepo::create_revision_in_tx(
        db,
        &mut tx,
        crate::CreateTaskRepositorySetRevision {
            task_id: task_id.to_owned(),
            expected_current_revision: current_repository_set.revision,
            expected_current_digest: current_repository_set.digest,
            repositories: repositories.to_vec(),
            source_kind: "test_fixture_repository_change".to_owned(),
            source_ref: None,
            decision_id: None,
            human_decision_request_id: None,
            force_new_revision: false,
            created_at: updated_at,
        },
    )
    .await
    .expect("current Task repository revision updates");
    tx.commit()
        .await
        .expect("Task repository transaction commits");
    task
}

async fn seed_multirepo_fixture(db: &SqliteDb, with_context: bool) -> MultiRepoFixture {
    let (project_id, primary_repo_id, agent_id) = seed_authorized_project_repo_agent(db).await;
    let task_id = seed_task(
        db,
        &project_id,
        &primary_repo_id,
        Some(&agent_id),
        "working".to_owned(),
        "M2 repository task",
    )
    .await;
    let affected_repo_id = add_task_repository(
        db,
        &project_id,
        &task_id,
        TaskRepositoryRole::Affected,
        "affected-repo",
    )
    .await;
    let context_repo_id = if with_context {
        Some(
            add_task_repository(
                db,
                &project_id,
                &task_id,
                TaskRepositoryRole::Context,
                "context-repo",
            )
            .await,
        )
    } else {
        None
    };
    MultiRepoFixture {
        project_id,
        task_id,
        primary_repo_id,
        affected_repo_id,
        context_repo_id,
        agent_id,
    }
}

async fn ensure_task_role(db: &SqliteDb, task_id: &str, role_name: &str) {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM task_role WHERE task_id = ? AND role = ?)")
            .bind(task_id)
            .bind(role_name)
            .fetch_one(db.pool())
            .await
            .expect("TaskRole lookup");
    if !exists {
        let now = now_rfc3339();
        TaskRoleRepo::create(
            db,
            CreateTaskRole {
                id: new_uuid_v4(),
                task_id: task_id.to_owned(),
                role: role_name.to_owned(),
                coordination_mode: None,
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("TaskRole creates");
    }
}

async fn insert_test_work_unit(
    db: &SqliteDb,
    task_id: &str,
    agent_id: &str,
    role: &str,
    requires_integration: bool,
    assigned_actor_id: Option<&str>,
) -> String {
    ensure_task_role(db, task_id, role).await;
    let now = now_rfc3339();
    let work_unit_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO work_unit (
            id, task_id, title, scope, status, role, assigned_actor_kind,
            assigned_actor_id, requires_integration, created_by_kind,
            created_by_id, version, created_at, updated_at
         ) VALUES (?, ?, ?, ?, 'open', ?, ?, ?, ?, 'agent', ?, 1, ?, ?)",
    )
    .bind(&work_unit_id)
    .bind(task_id)
    .bind(format!("{role} M2 WorkUnit"))
    .bind("M2 database fixture")
    .bind(role)
    .bind(assigned_actor_id.map(|_| "agent"))
    .bind(assigned_actor_id)
    .bind(i64::from(requires_integration))
    .bind(agent_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("WorkUnit fixture inserts");
    let has_repository_revision_table: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM sqlite_master
             WHERE type = 'table' AND name = 'task_repository_set_revision'
         )",
    )
    .fetch_one(db.pool())
    .await
    .expect("repository revision schema lookup");
    if has_repository_revision_table {
        let repository_set = TaskRepositorySetRepo::get_current(db, task_id)
            .await
            .expect("Task repository revision initializes")
            .expect("Task exists");
        TaskRepositorySetRepo::pin_work_unit(db, &work_unit_id, task_id, repository_set.revision)
            .await
            .expect("WorkUnit pins the current Task repository revision");
    }
    work_unit_id
}

async fn create_test_work_unit_workspace(
    db: &SqliteDb,
    task_id: &str,
    work_unit_id: &str,
    group_id: &str,
    repo_id: &str,
    before_sha: &str,
) -> String {
    let now = now_rfc3339();
    let workspace_id = new_uuid_v4();
    WorkUnitWorkspaceRepo::create_for_work_unit(
        db,
        CreateWorkUnitWorkspace {
            workspace: CreateWorkspace {
                id: workspace_id.clone(),
                task_id: task_id.to_owned(),
                repo_id: repo_id.to_owned(),
                worktree_path: format!("/tmp/forge-groups/{group_id}/{repo_id}"),
                branch: format!("agent/{task_id}-{work_unit_id}"),
                status: WorkspaceStatus::Ready,
                before_sha: Some(before_sha.to_owned()),
                created_at: now.clone(),
                updated_at: now,
            },
            work_unit_id: work_unit_id.to_owned(),
            workspace_group_id: group_id.to_owned(),
        },
    )
    .await
    .expect("WorkUnit Workspace creates");
    workspace_id
}

async fn insert_legacy_completed_execution(
    db: &SqliteDb,
    task_id: &str,
    workspace_id: Option<&str>,
) -> String {
    let now = now_rfc3339();
    let execution_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
            id, task_id, role, status, workspace_id, created_at, updated_at
         ) VALUES (?, ?, 'executor', 'completed', ?, ?, ?)",
    )
    .bind(&execution_id)
    .bind(task_id)
    .bind(workspace_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("completed Execution fixture inserts");
    execution_id
}

async fn insert_review_subject_repository(
    db: &SqliteDb,
    row: &crate::WorkUnitReviewSubjectRepository,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO work_unit_review_subject_repository (
            review_work_unit_id, task_id, repo_id, reviewed_work_unit_id,
            reviewed_work_unit_version, result_execution_id, result_artifact_id,
            result_commit_sha, result_workspace_id, workspace_snapshot_digest,
            created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.review_work_unit_id)
    .bind(&row.task_id)
    .bind(&row.repo_id)
    .bind(&row.reviewed_work_unit_id)
    .bind(row.reviewed_work_unit_version)
    .bind(row.result_execution_id.as_deref())
    .bind(row.result_artifact_id.as_deref())
    .bind(row.result_commit_sha.as_deref())
    .bind(row.result_workspace_id.as_deref())
    .bind(row.workspace_snapshot_digest.as_deref())
    .bind(&row.created_at)
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn insert_test_review_subject_scalar(
    db: &SqliteDb,
    review_work_unit_id: &str,
    task_id: &str,
    reviewed_work_unit_id: &str,
    execution_id: &str,
) -> sqlx::Result<()> {
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO work_unit_review_subject (
            review_work_unit_id, task_id, reviewed_work_unit_id,
            reviewed_work_unit_version, result_execution_id, result_artifact_id,
            result_commit_sha, result_workspace_id, workspace_snapshot_digest,
            created_at
         ) VALUES (?, ?, ?, 1, ?, NULL, NULL, NULL, NULL, ?)",
    )
    .bind(review_work_unit_id)
    .bind(task_id)
    .bind(reviewed_work_unit_id)
    .bind(execution_id)
    .bind(now)
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn insert_test_result_requirement_scalar(
    db: &SqliteDb,
    work_unit_id: &str,
    task_id: &str,
    source_work_unit_id: &str,
    execution_id: &str,
) -> sqlx::Result<()> {
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO work_unit_result_requirement (
            work_unit_id, task_id, source_work_unit_id,
            source_work_unit_version, result_execution_id, result_artifact_id,
            result_commit_sha, result_workspace_id, workspace_snapshot_digest,
            created_at
         ) VALUES (?, ?, ?, 1, ?, NULL, NULL, NULL, NULL, ?)",
    )
    .bind(work_unit_id)
    .bind(task_id)
    .bind(source_work_unit_id)
    .bind(execution_id)
    .bind(now)
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn insert_result_requirement_repository(
    db: &SqliteDb,
    row: &crate::WorkUnitResultRequirementRepository,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO work_unit_result_requirement_repository (
            work_unit_id, task_id, repo_id, source_work_unit_id,
            source_work_unit_version, result_execution_id, result_artifact_id,
            result_commit_sha, result_workspace_id, workspace_snapshot_digest,
            created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.work_unit_id)
    .bind(&row.task_id)
    .bind(&row.repo_id)
    .bind(&row.source_work_unit_id)
    .bind(row.source_work_unit_version)
    .bind(&row.result_execution_id)
    .bind(row.result_artifact_id.as_deref())
    .bind(row.result_commit_sha.as_deref())
    .bind(row.result_workspace_id.as_deref())
    .bind(row.workspace_snapshot_digest.as_deref())
    .bind(&row.created_at)
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn seed_legacy_task_before_lifecycle(
    db: &SqliteDb,
    project_id: &str,
    repo_id: &str,
    status: &str,
    title: &str,
) -> String {
    let id = new_uuid_v4();
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO task (id, project_id, repo_id, title, status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(repo_id)
    .bind(title)
    .bind(status)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("historical Task fixture inserts before TaskLifecycle exists");
    id
}

async fn seed_pr8_human_reviewer_role(
    db: &SqliteDb,
    task_id: &str,
    user_id: &str,
) -> (String, String) {
    let now = now_rfc3339();
    let role = TaskRoleRepo::create(
        db,
        CreateTaskRole {
            id: new_uuid_v4(),
            task_id: task_id.to_owned(),
            role: "reviewer".to_owned(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("reviewer TaskRole creates");
    sqlx::query(
        "UPDATE task_role_capability_configuration
         SET configuration_json = ? WHERE task_role_id = ?",
    )
    .bind(r#"{"schema_version":1,"display_label":null,"capabilities":["formal_review"],"rework":null}"#)
    .bind(&role.id)
    .execute(db.pool())
    .await
    .expect("reviewer TaskRole receives its explicit formal_review capability");
    let membership = RoleMembershipRepo::add(
        db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: role.id.clone(),
            actor_kind: ActorKind::Human,
            actor_id: user_id.to_owned(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("active Human reviewer membership creates");
    (role.id, membership.id)
}

async fn seed_agent_task_role_member(
    db: &SqliteDb,
    task_id: &str,
    role_name: &str,
    agent_id: &str,
) {
    let now = now_rfc3339();
    let role_name = crate::canonical_task_role_name(role_name).expect("canonical TaskRole");
    let role = match TaskRoleRepo::get_by_task_and_role(db, task_id, &role_name)
        .await
        .expect("TaskRole lookup succeeds")
    {
        Some(role) => role,
        None => TaskRoleRepo::create(
            db,
            CreateTaskRole {
                id: new_uuid_v4(),
                task_id: task_id.to_owned(),
                role: role_name,
                coordination_mode: None,
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("TaskRole creates"),
    };
    RoleMembershipRepo::add(
        db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: role.id,
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.to_owned(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("Agent RoleMembership creates");
}

fn pr8_human_review_start_inputs(
    task_id: &str,
    user_id: &str,
    workspace_id: &str,
    execution_id: &str,
    created_at: &str,
) -> (
    CreateExecution,
    crate::CreateReviewExecutionSubject,
    CreateDomainEvent,
) {
    let base_sha = "a".repeat(40);
    let head_sha = "b".repeat(40);
    (
        CreateExecution {
            id: execution_id.to_owned(),
            task_id: task_id.to_owned(),
            agent_id: None,
            actor_ref: Some(crate::ActorRef::Human(user_id.to_owned())),
            harness_session_id: None,
            role: "reviewer".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: None,
            logs_path: None,
            before_sha: Some(base_sha.clone()),
            after_sha: Some(head_sha.clone()),
            error: None,
            executor_config_snapshot_json: None,
            workspace_id: Some(workspace_id.to_owned()),
            created_at: created_at.to_owned(),
            updated_at: created_at.to_owned(),
        },
        crate::CreateReviewExecutionSubject {
            execution_id: execution_id.to_owned(),
            task_id: task_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            base_commit_sha: base_sha,
            head_commit_sha: head_sha,
            workspace_snapshot_digest: "c".repeat(64),
            created_at: created_at.to_owned(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.started".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: execution_id.to_owned(),
            actor_type: "human".to_owned(),
            actor_id: Some(user_id.to_owned()),
            scope_type: "task".to_owned(),
            scope_id: task_id.to_owned(),
            correlation_id: execution_id.to_owned(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some(format!("human-review-execution-started:{execution_id}")),
            payload_json: "{}".to_owned(),
            created_at: created_at.to_owned(),
        },
    )
}

fn pr8_workspace_free_human_review_start_inputs(
    task_id: &str,
    user_id: &str,
    execution_id: &str,
    created_at: &str,
) -> (CreateExecution, CreateDomainEvent) {
    let (mut execution, _unused_subject, event) =
        pr8_human_review_start_inputs(task_id, user_id, "workspace-free", execution_id, created_at);
    execution.workspace_id = None;
    execution.before_sha = None;
    execution.after_sha = None;
    (execution, event)
}

async fn seed_pr6_orchestrator_event(
    db: &SqliteDb,
) -> (String, String, String, crate::DomainEvent) {
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(db).await;
    let owner_id = seed_user(db).await;
    sqlx::query("UPDATE project SET owner_id = ? WHERE id = ?")
        .bind(&owner_id)
        .bind(&project_id)
        .execute(db.pool())
        .await
        .expect("Project has a durable owner");
    ProjectMemberRepo::add_member(
        db,
        CreateProjectMember {
            id: new_uuid_v4(),
            project_id: project_id.clone(),
            user_id: owner_id.clone(),
            role: "owner".to_owned(),
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("Project owner membership");
    sqlx::query("UPDATE agent_identity SET owner_id = ? WHERE id = ?")
        .bind(&owner_id)
        .bind(&agent_id)
        .execute(db.pool())
        .await
        .expect("Agent has a durable owner");
    sqlx::query(
        "UPDATE daemon SET owner_id = ?
         WHERE id = (SELECT daemon_id FROM agent_current WHERE id = ?)",
    )
    .bind(&owner_id)
    .bind(&agent_id)
    .execute(db.pool())
    .await
    .expect("Agent daemon has the same durable owner");
    let daemon_id = AgentRepo::get_by_id(db, &agent_id)
        .await
        .expect("Agent loads")
        .expect("Agent exists")
        .daemon_id
        .expect("Agent has its daemon");
    DaemonRepo::update_report(
        db,
        crate::UpdateDaemonReport {
            id: daemon_id,
            detected_clis_json: r#"[{"kind":"shell","availability":"authenticated"}]"#.to_owned(),
            labels_json: None,
            status: DaemonStatus::Online,
            last_report_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("Agent daemon reports its authenticated harness");
    let task_id = seed_task(
        db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_owned(),
        "PR6 task",
    )
    .await;
    let now = now_rfc3339();
    let role = TaskRoleRepo::create(
        db,
        CreateTaskRole {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            role: "orchestrator".to_owned(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("orchestrator TaskRole creates");
    sqlx::query(
        "UPDATE task_role_capability_configuration
         SET configuration_json = ? WHERE task_role_id = ?",
    )
    .bind(r#"{"schema_version":1,"display_label":null,"capabilities":["orchestration"],"rework":null}"#)
    .bind(&role.id)
    .execute(db.pool())
    .await
    .expect("orchestrator TaskRole receives its explicit orchestration capability");
    RoleMembershipRepo::add(
        db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: role.id.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("orchestrator membership creates");
    let event = DomainEventRepo::append_event(
        db,
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "task.created".to_owned(),
            entity_type: "task".to_owned(),
            entity_id: task_id.clone(),
            actor_type: "human".to_owned(),
            actor_id: Some(new_uuid_v4()),
            scope_type: "task".to_owned(),
            scope_id: task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: serde_json::json!({"task_id": task_id}).to_string(),
            created_at: now,
        },
    )
    .await
    .expect("durable event appends");
    (task_id, agent_id, role.id, event)
}

async fn authorized_agent_execution_snapshot(db: &SqliteDb, agent_id: &str) -> String {
    let agent = AgentRepo::get_by_id(db, agent_id)
        .await
        .expect("Agent loads")
        .expect("Agent exists");
    let daemon_id = agent.daemon_id.as_deref().expect("Agent daemon binding");
    let daemon = DaemonRepo::get_by_id(db, daemon_id)
        .await
        .expect("daemon loads")
        .expect("daemon exists");
    serde_json::json!({
        "agent_id": agent.id,
        "agent_daemon_id": agent.daemon_id,
        "daemon_authority": crate::daemon_authority_snapshot(&agent, &daemon),
        "executor_type": agent.executor_type,
        "resolved_daemon_id": daemon.id,
        "config": {},
    })
    .to_string()
}

#[tokio::test]
async fn orchestrator_execution_admission_rechecks_project_account() {
    let db = sqlite_db().await;
    let (task_id, agent_id, task_role_id, source_event) = seed_pr6_orchestrator_event(&db).await;
    let other_owner_id = seed_user(&db).await;
    let task = TaskRepo::get_by_id(&db, &task_id, false)
        .await
        .expect("Task loads")
        .expect("Task exists");
    let now = now_rfc3339();
    let wake_id = new_uuid_v4();
    OrchestratorWakeRepo::admit_orchestrator_wake(
        &db,
        CreateOrchestratorWake {
            id: wake_id.clone(),
            event_id: source_event.id.clone(),
            event_sequence: source_event.sequence,
            task_id: task_id.clone(),
            task_role_id,
            coordination_mode: Some(CoordinationMode::Collaborative),
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.clone(),
            work_unit_id: None,
            correlation_id: source_event.correlation_id.clone(),
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 1,
            policy_digest: "digest-v1".to_owned(),
            task_role_version: 2,
            task_role_policy_json: "{}".to_owned(),
            coordination_request_id: None,
            available_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("wake admits under the initial same-account authority");
    let lease_owner = "orchestrator-project-account-fence";
    OrchestratorWakeRepo::claim_orchestrator_wake(
        &db,
        ClaimOrchestratorWake {
            lease_owner: lease_owner.to_owned(),
            now: now.clone(),
            leased_until: "2099-01-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .expect("wake claim succeeds")
    .expect("wake is leased");
    let execution_id = new_uuid_v4();
    let attempt = OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        &db,
        crate::ReserveOrchestratorWakeExecution {
            wake_id: wake_id.clone(),
            lease_owner: lease_owner.to_owned(),
            execution_id: execution_id.clone(),
            now: now.clone(),
        },
    )
    .await
    .expect("exact attempt reserves");
    let execution_config_snapshot = authorized_agent_execution_snapshot(&db, &agent_id).await;

    // Model an authority change after service preflight and before the
    // transactional Execution admission.
    sqlx::query("UPDATE project SET owner_id = ? WHERE id = ?")
        .bind(other_owner_id)
        .bind(&task.project_id)
        .execute(db.pool())
        .await
        .expect("Project authority changes before durable admission");

    let result = ExecutionRepo::create_orchestrator_execution(
        &db,
        CreateExecution {
            id: execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: Some(crate::ActorRef::Agent(agent_id.clone())),
            role: "orchestrator".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            harness_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some("orchestrate".to_owned()),
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(execution_config_snapshot),
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &wake_id,
        attempt.attempt_number,
        lease_owner,
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.started".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: execution_id.clone(),
            actor_type: "agent".to_owned(),
            actor_id: Some(agent_id),
            scope_type: "task".to_owned(),
            scope_id: task_id,
            correlation_id: source_event.correlation_id,
            causation_id: Some(source_event.id),
            causation_depth: 1,
            dedupe_key: Some(format!("execution.started:{execution_id}")),
            payload_json: "{}".to_owned(),
            created_at: now,
        },
    )
    .await;

    assert!(matches!(result, Err(DbError::VersionConflict)));
    let execution_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution WHERE id = ?")
        .bind(&execution_id)
        .fetch_one(db.pool())
        .await
        .expect("Execution absence is checked");
    assert_eq!(execution_count, 0);
    let started_receipt_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_event
         WHERE entity_id = ? AND event_type = 'execution.started'",
    )
    .bind(&execution_id)
    .fetch_one(db.pool())
    .await
    .expect("start receipt absence is checked");
    assert_eq!(started_receipt_count, 0);
}

#[derive(Clone, Copy)]
enum Pr6ActionEffect {
    Message,
    Handoff,
    WorkUnit,
    Proposal,
}

impl Pr6ActionEffect {
    fn action_type(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Handoff => "handoff",
            Self::WorkUnit => "work_unit",
            Self::Proposal => "proposal",
        }
    }

    fn event_type(self) -> &'static str {
        match self {
            Self::Message => "message.created",
            Self::Handoff => "handoff.created",
            Self::WorkUnit => "work_unit.created",
            Self::Proposal => "proposal.created",
        }
    }

    fn entity_type(self) -> &'static str {
        self.action_type()
    }
}

struct Pr6ActionEffectContext<'a> {
    result_id: &'a str,
    task_id: &'a str,
    role_id: &'a str,
    actor_id: &'a str,
    execution_id: &'a str,
    start_event: &'a crate::DomainEvent,
}

async fn write_pr6_action_effect(
    db: &SqliteDb,
    effect: Pr6ActionEffect,
    context: Pr6ActionEffectContext<'_>,
) -> crate::Result<()> {
    let Pr6ActionEffectContext {
        result_id,
        task_id,
        role_id,
        actor_id,
        execution_id,
        start_event,
    } = context;
    let now = now_rfc3339();
    let mut transaction = db.pool().begin().await?;
    match effect {
        Pr6ActionEffect::Message => {
            sqlx::query(
                "INSERT INTO message (
                    id, task_id, sender_actor_kind, sender_actor_id, target_kind,
                    target_actor_kind, target_actor_id, target_role_id, body, created_at
                 ) VALUES (?, ?, 'agent', ?, 'task', NULL, NULL, NULL, 'message', ?)",
            )
            .bind(result_id)
            .bind(task_id)
            .bind(actor_id)
            .bind(&now)
            .execute(&mut *transaction)
            .await?;
        }
        Pr6ActionEffect::Handoff => {
            sqlx::query(
                "INSERT INTO handoff (
                    id, task_id, created_by_actor_kind, created_by_actor_id,
                    source_role_id, target_kind, target_actor_kind, target_actor_id,
                    target_role_id, intent, parent_execution_id, expected_policy_ref,
                    status, version, created_at, updated_at
                 ) VALUES (?, ?, 'agent', ?, ?, 'task', NULL, NULL, NULL,
                           'question', ?, 'forge.orchestrator.wake-policy',
                           'pending', 1, ?, ?)",
            )
            .bind(result_id)
            .bind(task_id)
            .bind(actor_id)
            .bind(role_id)
            .bind(execution_id)
            .bind(&now)
            .bind(&now)
            .execute(&mut *transaction)
            .await?;
        }
        Pr6ActionEffect::WorkUnit => {
            sqlx::query(
                "INSERT INTO work_unit (
                    id, task_id, title, scope, status, role, requires_integration,
                    created_by_kind, created_by_id, version, created_at, updated_at
                 ) VALUES (?, ?, 'action result', 'bounded test scope', 'open',
                           'orchestrator', 0, 'agent', ?, 1, ?, ?)",
            )
            .bind(result_id)
            .bind(task_id)
            .bind(actor_id)
            .bind(&now)
            .bind(&now)
            .execute(&mut *transaction)
            .await?;
        }
        Pr6ActionEffect::Proposal => {
            sqlx::query(
                "INSERT INTO proposal (
                    id, task_id, proposer_actor_kind, proposer_actor_id,
                    target_kind, target_id, action, reason, target_version,
                    status, created_at
                 ) VALUES (?, ?, 'agent', ?, 'task', ?, 'merge', 'test proposal',
                           1, 'open', ?)",
            )
            .bind(result_id)
            .bind(task_id)
            .bind(actor_id)
            .bind(task_id)
            .bind(&now)
            .execute(&mut *transaction)
            .await?;
        }
    }

    let event = crate::CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: effect.event_type().to_owned(),
        entity_type: effect.entity_type().to_owned(),
        entity_id: result_id.to_owned(),
        actor_type: "agent".to_owned(),
        actor_id: Some(actor_id.to_owned()),
        scope_type: "task".to_owned(),
        scope_id: task_id.to_owned(),
        correlation_id: start_event.correlation_id.clone(),
        causation_id: Some(start_event.id.clone()),
        causation_depth: start_event.causation_depth + 1,
        dedupe_key: None,
        payload_json: "{}".to_owned(),
        created_at: now,
    };
    if let Err(error) = DomainEventRepo::append_event_in_tx(db, &mut transaction, &event).await {
        transaction.rollback().await?;
        return Err(error);
    }
    transaction.commit().await?;
    Ok(())
}

#[tokio::test]
async fn pr6_action_effect_guard_is_atomic_for_each_typed_result_mapping() {
    let db = sqlite_db().await;
    let (task_id, agent_id, role_id, source_event) = seed_pr6_orchestrator_event(&db).await;
    let now = now_rfc3339();
    let wake_id = new_uuid_v4();
    OrchestratorWakeRepo::admit_orchestrator_wake(
        &db,
        CreateOrchestratorWake {
            id: wake_id.clone(),
            event_id: source_event.id.clone(),
            event_sequence: source_event.sequence,
            task_id: task_id.clone(),
            task_role_id: role_id.clone(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.clone(),
            work_unit_id: None,
            correlation_id: source_event.correlation_id.clone(),
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 1,
            policy_digest: "digest-v1".to_owned(),
            task_role_version: 2,
            task_role_policy_json: "{}".to_owned(),
            coordination_request_id: None,
            available_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("wake admits under the initial TaskRole snapshot");
    OrchestratorWakeRepo::claim_orchestrator_wake(
        &db,
        ClaimOrchestratorWake {
            lease_owner: "pr6-effect-guard".to_owned(),
            now: now.clone(),
            leased_until: "2026-10-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .expect("wake claim succeeds")
    .expect("wake is leased");
    let execution_id = new_uuid_v4();
    let attempt = OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        &db,
        crate::ReserveOrchestratorWakeExecution {
            wake_id: wake_id.clone(),
            lease_owner: "pr6-effect-guard".to_owned(),
            execution_id: execution_id.clone(),
            now: now.clone(),
        },
    )
    .await
    .expect("exact attempt reserves");
    let execution_config_snapshot = authorized_agent_execution_snapshot(&db, &agent_id).await;
    let started_event_id = new_uuid_v4();
    ExecutionRepo::create_orchestrator_execution(
        &db,
        CreateExecution {
            id: execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: Some(crate::ActorRef::Agent(agent_id.clone())),
            role: "orchestrator".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            harness_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some(r#"{"actions":[]}"#.to_owned()),
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(execution_config_snapshot),
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &wake_id,
        attempt.attempt_number,
        "pr6-effect-guard",
        CreateDomainEvent {
            id: started_event_id,
            event_type: "execution.started".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: execution_id.clone(),
            actor_type: "agent".to_owned(),
            actor_id: Some(agent_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: task_id.clone(),
            correlation_id: source_event.correlation_id.clone(),
            causation_id: Some(source_event.id),
            causation_depth: 1,
            dedupe_key: Some(format!("execution.started:{execution_id}")),
            payload_json: "{}".to_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("Execution start and provenance event are durable");
    OrchestratorWakeRepo::transition_orchestrator_wake_execution(
        &db,
        crate::TransitionOrchestratorWakeExecution {
            wake_id: wake_id.clone(),
            attempt_number: attempt.attempt_number,
            execution_id: execution_id.clone(),
            lease_owner: None,
            expected_state: Some("reserved".to_owned()),
            state: "running".to_owned(),
            last_error: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("attempt is running");
    OrchestratorWakeRepo::transition_orchestrator_wake(
        &db,
        crate::TransitionOrchestratorWake {
            id: wake_id.clone(),
            expected_state: Some(crate::OrchestratorWakeState::Leased),
            lease_owner: None,
            state: crate::OrchestratorWakeState::Running,
            available_at: None,
            current_attempt: None,
            last_error: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("wake enters terminal reconciliation state");
    ExecutionRepo::update(
        &db,
        UpdateExecution {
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
            after_sha: None,
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("exact orchestrator Execution completes");
    let start_event =
        DomainEventRepo::get_event_by_dedupe(&db, &format!("execution.started:{execution_id}"))
            .await
            .expect("start event lookup succeeds")
            .expect("exact start event exists");

    let effects = [
        Pr6ActionEffect::Message,
        Pr6ActionEffect::Handoff,
        Pr6ActionEffect::WorkUnit,
        Pr6ActionEffect::Proposal,
    ];
    let result_ids = effects.map(|_| new_uuid_v4());
    for (index, effect) in effects.into_iter().enumerate() {
        OrchestratorWakeRepo::reserve_orchestrator_action(
            &db,
            ReserveOrchestratorAction {
                execution_id: execution_id.clone(),
                action_index: index as i64,
                action_type: effect.action_type().to_owned(),
                action_digest: format!("digest-{index}"),
                result_id: result_ids[index].clone(),
                now: now.clone(),
            },
        )
        .await
        .expect("typed action reserves under current policy");
    }
    for (index, (effect, result_id)) in effects.into_iter().zip(result_ids.iter()).enumerate() {
        write_pr6_action_effect(
            &db,
            effect,
            Pr6ActionEffectContext {
                result_id,
                task_id: &task_id,
                role_id: &role_id,
                actor_id: &agent_id,
                execution_id: &execution_id,
                start_event: &start_event,
            },
        )
        .await
        .expect("current TaskRole snapshot permits effect and event atomically");
        let state: String = sqlx::query_scalar(
            "SELECT state FROM orchestrator_action WHERE execution_id = ? AND action_index = ?",
        )
        .bind(&execution_id)
        .bind(index as i64)
        .fetch_one(db.pool())
        .await
        .expect("effect transaction commits its action receipt");
        assert_eq!(
            state,
            "completed",
            "{} effect, event, and receipt commit together",
            effect.action_type()
        );
    }

    let orphaned_receipt_id = new_uuid_v4();
    OrchestratorWakeRepo::reserve_orchestrator_action(
        &db,
        ReserveOrchestratorAction {
            execution_id: execution_id.clone(),
            action_index: effects.len() as i64,
            action_type: "message".to_owned(),
            action_digest: "crash-after-effect".to_owned(),
            result_id: orphaned_receipt_id.clone(),
            now: now.clone(),
        },
    )
    .await
    .expect("recovery action reserves under P1");
    sqlx::query("DROP TRIGGER pr6_orchestrator_action_effect_receipt")
        .execute(db.pool())
        .await
        .expect("simulate the old V096-only receipt boundary");
    sqlx::query("DELETE FROM _migration WHERE version = 97")
        .execute(db.pool())
        .await
        .expect("allow V097 receipt recovery to run once more");
    write_pr6_action_effect(
        &db,
        Pr6ActionEffect::Message,
        Pr6ActionEffectContext {
            result_id: &orphaned_receipt_id,
            task_id: &task_id,
            role_id: &role_id,
            actor_id: &agent_id,
            execution_id: &execution_id,
            start_event: &start_event,
        },
    )
    .await
    .expect("V096 commits a valid effect while the separate receipt trigger is absent");
    let orphan_state: String =
        sqlx::query_scalar("SELECT state FROM orchestrator_action WHERE result_id = ?")
            .bind(&orphaned_receipt_id)
            .fetch_one(db.pool())
            .await
            .expect("pre-recovery action state loads");
    assert_eq!(orphan_state, "reserved");

    let stale_result_ids = effects.map(|_| new_uuid_v4());
    for (index, effect) in effects.into_iter().enumerate() {
        OrchestratorWakeRepo::reserve_orchestrator_action(
            &db,
            ReserveOrchestratorAction {
                execution_id: execution_id.clone(),
                action_index: (index + effects.len() + 1) as i64,
                action_type: effect.action_type().to_owned(),
                action_digest: format!("stale-digest-{index}"),
                result_id: stale_result_ids[index].clone(),
                now: now.clone(),
            },
        )
        .await
        .expect("second typed action set is reserved while policy P1 is current");
    }
    TaskRoleRepo::update(
        &db,
        UpdateTaskRole {
            id: role_id.clone(),
            expected_version: 2,
            coordination_mode: None,
            policy_json: Some(r#"{"allowed_actions":["message"]}"#.to_owned()),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("TaskRole changes to policy P2 after admission");

    // V097 is a historical migration whose recovery predicate used the
    // Execution purpose column. This disposable current-schema fixture
    // temporarily supplies the exact legacy value for the exact orchestrator
    // Execution under test so the old migration can be replayed; it is dropped
    // immediately afterward and never enters the current runtime schema.
    sqlx::query("ALTER TABLE execution ADD COLUMN purpose TEXT")
        .execute(db.pool())
        .await
        .expect("temporary V097 compatibility column adds to the disposable DB");
    sqlx::query("UPDATE execution SET purpose = 'orchestrate' WHERE id = ?")
        .bind(&execution_id)
        .execute(db.pool())
        .await
        .expect("exact fixture Execution has its historical orchestration purpose");
    crate::run_migrations(db.pool())
        .await
        .expect("V097 repairs the committed V096 effect receipt");
    sqlx::query("ALTER TABLE execution DROP COLUMN purpose")
        .execute(db.pool())
        .await
        .expect("temporary V097 compatibility column is removed again");
    let recovered_state: String =
        sqlx::query_scalar("SELECT state FROM orchestrator_action WHERE result_id = ?")
            .bind(&orphaned_receipt_id)
            .fetch_one(db.pool())
            .await
            .expect("recovered action state loads");
    assert_eq!(recovered_state, "completed");

    for (effect, result_id) in effects.into_iter().zip(stale_result_ids.iter()) {
        let error = write_pr6_action_effect(
            &db,
            effect,
            Pr6ActionEffectContext {
                result_id,
                task_id: &task_id,
                role_id: &role_id,
                actor_id: &agent_id,
                execution_id: &execution_id,
                start_event: &start_event,
            },
        )
        .await
        .expect_err("stale snapshot aborts the effect transaction");
        assert!(matches!(error, DbError::StaleOrchestratorAction));
        let effect_count: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM {} WHERE id = ?",
            effect.entity_type()
        ))
        .bind(result_id)
        .fetch_one(db.pool())
        .await
        .expect("effect rollback is visible");
        let event_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event WHERE entity_id = ? AND event_type = ?",
        )
        .bind(result_id)
        .bind(effect.event_type())
        .fetch_one(db.pool())
        .await
        .expect("event rollback is visible");
        assert_eq!(
            effect_count,
            0,
            "stale {} row rolls back",
            effect.action_type()
        );
        assert_eq!(
            event_count,
            0,
            "stale {} event rolls back",
            effect.action_type()
        );
        let state: String =
            sqlx::query_scalar("SELECT state FROM orchestrator_action WHERE result_id = ?")
                .bind(result_id)
                .fetch_one(db.pool())
                .await
                .expect("rejected action receipt remains reserved");
        assert_eq!(state, "reserved");
    }

    // V186 regression: a later Human event on an orchestrator-created
    // WorkUnit must not revalidate the original action receipt. Only the
    // effect-creation event belongs to that authority boundary.
    let work_unit_result_id = result_ids[2].clone();
    let owner_id: String = sqlx::query_scalar(
        "SELECT project.owner_id
         FROM project JOIN task ON task.project_id = project.id
         WHERE task.id = ?",
    )
    .bind(&task_id)
    .fetch_one(db.pool())
    .await
    .expect("Task Project owner loads");
    DomainEventRepo::append_event(
        &db,
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "work_unit.status_changed".to_owned(),
            entity_type: "work_unit".to_owned(),
            entity_id: work_unit_result_id,
            actor_type: "human".to_owned(),
            actor_id: Some(owner_id),
            scope_type: "task".to_owned(),
            scope_id: task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: serde_json::json!({ "status": "completed" }).to_string(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .expect("a later Human WorkUnit event is independent of the completed orchestrator action");

    let normal_message_id = new_uuid_v4();
    write_pr6_action_effect(
        &db,
        Pr6ActionEffect::Message,
        Pr6ActionEffectContext {
            result_id: &normal_message_id,
            task_id: &task_id,
            role_id: &role_id,
            actor_id: &agent_id,
            execution_id: &execution_id,
            start_event: &start_event,
        },
    )
    .await
    .expect("ordinary Agent Message without an orchestrator_action remains writable");
}

#[tokio::test]
async fn pr6_wake_admission_is_deduplicated_and_lease_expiry_is_retryable() {
    let db = sqlite_db().await;
    let (task_id, agent_id, role_id, event) = seed_pr6_orchestrator_event(&db).await;
    let now = "2026-09-30T12:00:00Z";
    let unauthorized = ExecutionRepo::create(
        &db,
        CreateExecution {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: Some(crate::ActorRef::Agent(agent_id.clone())),
            role: "orchestrator".to_owned(),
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
            executor_config_snapshot_json: Some("{}".to_owned()),
            workspace_id: None,
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        },
    )
    .await;
    assert!(
        unauthorized.is_err(),
        "workspace-free orchestrator Execution needs a durable wake"
    );

    let create = |id: String| CreateOrchestratorWake {
        id,
        event_id: event.id.clone(),
        event_sequence: event.sequence,
        task_id: task_id.clone(),
        task_role_id: role_id.clone(),
        coordination_mode: Some(CoordinationMode::Collaborative),
        actor_kind: ActorKind::Agent,
        actor_id: agent_id.clone(),
        work_unit_id: None,
        correlation_id: event.correlation_id.clone(),
        causation_id: None,
        causation_depth: 0,
        policy_ref: "forge.orchestrator.wake-policy".to_owned(),
        policy_version: 1,
        policy_digest: "digest-v1".to_owned(),
        task_role_version: 2,
        task_role_policy_json: "{}".to_owned(),
        coordination_request_id: None,
        available_at: now.to_owned(),
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
    };
    let first_id = new_uuid_v4();
    assert!(
        OrchestratorWakeRepo::admit_orchestrator_wake(&db, create(first_id.clone()))
            .await
            .expect("first admission succeeds")
    );
    assert!(
        !OrchestratorWakeRepo::admit_orchestrator_wake(&db, create(new_uuid_v4()))
            .await
            .expect("replay admission succeeds")
    );

    let claim = |owner: &str, time: &str, lease: &str| ClaimOrchestratorWake {
        lease_owner: owner.to_owned(),
        now: time.to_owned(),
        leased_until: lease.to_owned(),
    };
    let transition = |operation, state, version| crate::TransitionTaskDispatch {
        task_id: task_id.clone(),
        operation,
        state,
        expected_intent_version: version,
        requested_by_kind: "system".to_owned(),
        requested_by_id: None,
        reason: None,
        idempotency_key: format!("dispatch-{version}"),
        request_digest: "a".repeat(64),
        receipt_id: new_uuid_v4(),
        created_at: now.to_owned(),
    };
    TaskLifecycleRepo::transition_task_dispatch(
        &db,
        transition(
            crate::TaskDispatchOperation::Pause,
            crate::TaskDispatchState::Paused,
            1,
        ),
    )
    .await
    .expect("pause before claiming an ordinary event");
    assert!(OrchestratorWakeRepo::claim_orchestrator_wake(
        &db,
        claim("paused", now, "2026-09-30T12:01:00Z"),
    )
    .await
    .expect("paused claim query succeeds")
    .is_none());
    TaskLifecycleRepo::transition_task_dispatch(
        &db,
        transition(
            crate::TaskDispatchOperation::Resume,
            crate::TaskDispatchState::Running,
            2,
        ),
    )
    .await
    .expect("resume releases the same pending event");
    let leased = OrchestratorWakeRepo::claim_orchestrator_wake(
        &db,
        claim("process-a", now, "2026-09-30T12:01:00Z"),
    )
    .await
    .expect("claim succeeds")
    .expect("wake is claimed");
    assert_eq!(leased.id, first_id);
    assert!(OrchestratorWakeRepo::claim_orchestrator_wake(
        &db,
        claim("process-b", now, "2026-09-30T12:01:00Z"),
    )
    .await
    .expect("concurrent claim query succeeds")
    .is_none());

    let retried = OrchestratorWakeRepo::claim_orchestrator_wake(
        &db,
        claim("process-b", "2026-09-30T12:01:01Z", "2026-09-30T12:02:01Z"),
    )
    .await
    .expect("expired lease can be reclaimed")
    .expect("wake remains pending for recovery");
    assert_eq!(retried.id, first_id);
    assert_eq!(retried.lease_owner.as_deref(), Some("process-b"));
}

#[tokio::test]
async fn pr6_cross_task_event_cannot_admit_an_orchestrator_wake() {
    let db = sqlite_db().await;
    let (task_id, agent_id, _, event) = seed_pr6_orchestrator_event(&db).await;
    let source_task = TaskRepo::get_by_id(&db, &task_id, false)
        .await
        .expect("source task loads")
        .expect("source task exists");
    let second_task_id = new_uuid_v4();
    TaskRepo::create(
        &db,
        CreateTask {
            id: second_task_id.clone(),
            project_id: source_task.project_id,
            repo_id: source_task.repo_id,
            repositories: Vec::new(),
            parent_task_id: None,
            subtask_order: None,
            title: "Different Task scope".to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            merge_config: None,
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("second task creates");
    let second_role_id = new_uuid_v4();
    TaskRoleRepo::create(
        &db,
        CreateTaskRole {
            id: second_role_id.clone(),
            task_id: second_task_id.clone(),
            role: "orchestrator".to_owned(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            policy_json: "{}".to_owned(),
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("second TaskRole creates");
    RoleMembershipRepo::add(
        &db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: second_role_id.clone(),
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("same Actor also holds the second Task role");

    let result = OrchestratorWakeRepo::admit_orchestrator_wake(
        &db,
        CreateOrchestratorWake {
            id: new_uuid_v4(),
            event_id: event.id,
            event_sequence: event.sequence,
            task_id: second_task_id,
            task_role_id: second_role_id,
            coordination_mode: Some(CoordinationMode::Collaborative),
            actor_kind: ActorKind::Agent,
            actor_id: agent_id,
            work_unit_id: None,
            correlation_id: event.correlation_id,
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 1,
            policy_digest: "digest-v1".to_owned(),
            task_role_version: 2,
            task_role_policy_json: "{}".to_owned(),
            coordination_request_id: None,
            available_at: now_rfc3339(),
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await;
    assert!(
        result.is_err(),
        "durable event scope must exactly match the wake Task"
    );
}

#[tokio::test]
async fn pr6_two_sqlite_pools_compete_for_event_and_wake_authority() {
    let directory = tempfile::tempdir().expect("temporary database directory creates");
    let database_url = format!("sqlite://{}", directory.path().join("pr6.sqlite").display());
    let pool_a = create_sqlite_pool(&database_url)
        .await
        .expect("first process pool creates");
    run_migrations(&pool_a)
        .await
        .expect("first process migrates the shared database");
    let db_a = SqliteDb::new(pool_a);
    let db_b = SqliteDb::new(
        create_sqlite_pool(&database_url)
            .await
            .expect("second process pool opens the same database"),
    );
    let (task_id, agent_id, role_id, event) = seed_pr6_orchestrator_event(&db_a).await;
    sqlx::query(
        "UPDATE event_consumer_cursor
         SET last_sequence = ?, version = version + 1
         WHERE consumer_name = 'task-orchestrator-wakes'",
    )
    .bind(event.sequence - 1)
    .execute(db_a.pool())
    .await
    .expect("consumer cursor starts immediately before the target event");

    let event_claim = |owner: &str, now: &str, until: &str| ClaimDomainEvents {
        consumer_name: "task-orchestrator-wakes".to_owned(),
        lease_owner: owner.to_owned(),
        now: now.to_owned(),
        leased_until: until.to_owned(),
        limit: 1,
    };
    let (claim_a, claim_b) = tokio::join!(
        DomainEventRepo::claim_event_batch(
            &db_a,
            event_claim("process-a", "2026-09-30T12:00:00Z", "2026-09-30T12:01:00Z"),
        ),
        DomainEventRepo::claim_event_batch(
            &db_b,
            event_claim("process-b", "2026-09-30T12:00:00Z", "2026-09-30T12:01:00Z"),
        ),
    );
    let claim_a = claim_a.expect("first process claims or observes another lease");
    let claim_b = claim_b.expect("second process claims or observes another lease");
    assert_ne!(claim_a.is_empty(), claim_b.is_empty());
    assert_eq!(claim_a.len() + claim_b.len(), 1);
    assert_eq!(claim_a.first().or(claim_b.first()).unwrap().id, event.id);

    let retry = DomainEventRepo::claim_event_batch(
        &db_b,
        event_claim("process-b", "2026-09-30T12:01:01Z", "2026-09-30T12:02:01Z"),
    )
    .await
    .expect("expired source-event lease can be reclaimed");
    assert_eq!(retry.first().unwrap().id, event.id);

    let now = "2026-09-30T12:02:00Z";
    let wake_id = new_uuid_v4();
    assert!(OrchestratorWakeRepo::admit_orchestrator_wake(
        &db_a,
        CreateOrchestratorWake {
            id: wake_id.clone(),
            event_id: event.id.clone(),
            event_sequence: event.sequence,
            task_id,
            task_role_id: role_id,
            coordination_mode: Some(CoordinationMode::Collaborative),
            actor_kind: ActorKind::Agent,
            actor_id: agent_id,
            work_unit_id: None,
            correlation_id: event.correlation_id,
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 1,
            policy_digest: "digest-v1".to_owned(),
            task_role_version: 2,
            task_role_policy_json: "{}".to_owned(),
            coordination_request_id: None,
            available_at: now.to_owned(),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        },
    )
    .await
    .expect("wake admission succeeds"));
    let wake_claim = |owner: &str, now: &str, until: &str| ClaimOrchestratorWake {
        lease_owner: owner.to_owned(),
        now: now.to_owned(),
        leased_until: until.to_owned(),
    };
    let (claim_a, claim_b) = tokio::join!(
        OrchestratorWakeRepo::claim_orchestrator_wake(
            &db_a,
            wake_claim("process-a", now, "2026-09-30T12:03:00Z"),
        ),
        OrchestratorWakeRepo::claim_orchestrator_wake(
            &db_b,
            wake_claim("process-b", now, "2026-09-30T12:03:00Z"),
        ),
    );
    let claim_a = claim_a.expect("first wake claim succeeds");
    let claim_b = claim_b.expect("second wake claim succeeds");
    assert_ne!(claim_a.is_none(), claim_b.is_none());
    assert_eq!(claim_a.as_ref().or(claim_b.as_ref()).unwrap().id, wake_id);
}

#[tokio::test]
async fn pr6_action_reservation_reuses_one_uuid_and_rejects_changed_replay() {
    let db = sqlite_db().await;
    let (task_id, agent_id, role_id, source_event) = seed_pr6_orchestrator_event(&db).await;
    let now = now_rfc3339();
    let execution_id = new_uuid_v4();
    let wake_id = new_uuid_v4();
    OrchestratorWakeRepo::admit_orchestrator_wake(
        &db,
        CreateOrchestratorWake {
            id: wake_id.clone(),
            event_id: source_event.id.clone(),
            event_sequence: source_event.sequence,
            task_id: task_id.clone(),
            task_role_id: role_id,
            coordination_mode: Some(CoordinationMode::Collaborative),
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.clone(),
            work_unit_id: None,
            correlation_id: source_event.correlation_id.clone(),
            causation_id: None,
            causation_depth: 0,
            policy_ref: "forge.orchestrator.wake-policy".to_owned(),
            policy_version: 1,
            policy_digest: "digest-v1".to_owned(),
            task_role_version: 2,
            task_role_policy_json: "{}".to_owned(),
            coordination_request_id: None,
            available_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("wake admission succeeds");
    OrchestratorWakeRepo::claim_orchestrator_wake(
        &db,
        ClaimOrchestratorWake {
            lease_owner: "pr6-action-test".to_owned(),
            now: now.clone(),
            leased_until: "2026-10-01T00:00:00Z".to_owned(),
        },
    )
    .await
    .expect("wake claim succeeds")
    .expect("wake is claimed");
    let attempt = OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
        &db,
        crate::ReserveOrchestratorWakeExecution {
            wake_id: wake_id.clone(),
            lease_owner: "pr6-action-test".to_owned(),
            execution_id: execution_id.clone(),
            now: now.clone(),
        },
    )
    .await
    .expect("Execution attempt reservation succeeds");
    let execution_config_snapshot = authorized_agent_execution_snapshot(&db, &agent_id).await;
    let started_event_id = new_uuid_v4();
    let (_execution, _) = ExecutionRepo::create_orchestrator_execution(
        &db,
        CreateExecution {
            id: execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: Some(crate::ActorRef::Agent(agent_id.clone())),
            role: "orchestrator".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            harness_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some(r#"{"actions":[]}"#.to_owned()),
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(execution_config_snapshot),
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        &wake_id,
        attempt.attempt_number,
        "pr6-action-test",
        CreateDomainEvent {
            id: started_event_id,
            event_type: "execution.started".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: execution_id.clone(),
            actor_type: "agent".to_owned(),
            actor_id: Some(agent_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: task_id.clone(),
            correlation_id: source_event.correlation_id,
            causation_id: Some(source_event.id),
            causation_depth: 1,
            dedupe_key: Some(format!("execution.started:{execution_id}")),
            payload_json: "{}".to_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("exact leased wake creates its orchestrate Execution");
    ExecutionRepo::update(
        &db,
        UpdateExecution {
            id: execution_id.clone(),
            status: Some(ExecutionStatus::Completed),
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some(Some(r#"{"actions":[]}"#.to_owned())),
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("completed Execution can be used for action replay authority");
    assert_eq!(attempt.state, "reserved");

    let reserve = |digest: &str, result_id: String| ReserveOrchestratorAction {
        execution_id: execution_id.clone(),
        action_index: 0,
        action_type: "message".to_owned(),
        action_digest: digest.to_owned(),
        result_id,
        now: now.clone(),
    };
    let result_id = new_uuid_v4();
    let first = OrchestratorWakeRepo::reserve_orchestrator_action(
        &db,
        reserve("digest-a", result_id.clone()),
    )
    .await
    .expect("action reserves");
    let replay =
        OrchestratorWakeRepo::reserve_orchestrator_action(&db, reserve("digest-a", new_uuid_v4()))
            .await
            .expect("same action replay returns its reservation");
    assert_eq!(first.result_id, result_id);
    assert_eq!(replay.result_id, result_id);
    assert!(matches!(
        OrchestratorWakeRepo::reserve_orchestrator_action(&db, reserve("digest-b", new_uuid_v4()))
            .await,
        Err(DbError::IdempotencyConflict)
    ));

    let task = TaskRepo::get_by_id(&db, &task_id, false)
        .await
        .expect("Task remains readable before bounded teardown")
        .expect("Task exists");
    ProjectRepo::delete(&db, &task.project_id, None)
        .await
        .expect("guarded Project teardown removes PR6 wake history in dependency order");
    for table in [
        "orchestrator_wake",
        "orchestrator_wake_execution",
        "orchestrator_action",
    ] {
        let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(db.pool())
            .await
            .expect("PR6 teardown count reads");
        assert_eq!(count, 0, "Project teardown clears {table}");
    }
}

async fn seed_workspace_for_task(db: &SqliteDb, task_id: &str, repo_id: &str) -> String {
    let now = now_rfc3339();
    let workspace_id = new_uuid_v4();
    WorkspaceRepo::create(
        db,
        CreateWorkspace {
            id: workspace_id.clone(),
            task_id: task_id.to_owned(),
            repo_id: repo_id.to_owned(),
            worktree_path: format!("/tmp/forge/worktrees/{task_id}"),
            branch: format!("forge/{task_id}"),
            status: WorkspaceStatus::Ready,
            before_sha: None,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("workspace creates");
    workspace_id
}

#[tokio::test]
async fn work_unit_creation_under_active_legacy_task_authority_is_a_typed_conflict() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_authorized_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "in_progress".to_owned(),
        "Legacy Task authority fixture",
    )
    .await;
    let executor_config_snapshot_json = authorized_agent_execution_snapshot(&db, &agent_id).await;
    let now = now_rfc3339();
    ExecutionRepo::create(
        &db,
        CreateExecution {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: Some(crate::ActorRef::Agent(agent_id.clone())),
            harness_session_id: None,
            role: "implementer".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            agent_message_id: None,
            last_activity_at: Some(now.clone()),
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(executor_config_snapshot_json),
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("a legacy Task-scoped running Execution exists without a WorkUnit");
    let work_unit_id = new_uuid_v4();
    let error = crate::WorkUnitRepo::create(
        &db,
        crate::CreateWorkUnit {
            id: work_unit_id.clone(),
            task_id: task_id.clone(),
            parent_work_unit_id: None,
            title: "Racing WorkUnit".to_owned(),
            scope: "bounded test scope".to_owned(),
            execution_instructions: None,
            role: "implementer".to_owned(),
            assigned_actor: Some(crate::ActorRef::Agent(agent_id.clone())),
            requires_integration: false,
            provenance: None,
            artifact_input_ids: Vec::new(),
            repository_ids: Vec::new(),
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: crate::ActorRef::Agent(agent_id),
            created_at: now.clone(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "work_unit.created".to_owned(),
            entity_type: "work_unit".to_owned(),
            entity_id: work_unit_id,
            actor_type: "agent".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: task_id,
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now,
        },
    )
    .await
    .expect_err("the V091 legacy authority guard rejects the write");
    assert!(matches!(error, DbError::TaskWorkspaceAuthorityBusy));
}

#[tokio::test]
async fn active_workspace_lease_can_be_renewed_while_execution_is_running() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_authorized_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "in_progress".to_owned(),
        "Long-running repository task",
    )
    .await;
    let task = TaskRepo::get_by_id(&db, &task_id, true)
        .await
        .expect("task lookup after target membership seeding")
        .expect("task exists after assignment");
    let executor_config_snapshot_json = authorized_agent_execution_snapshot(&db, &agent_id).await;
    let now = chrono::Utc::now();
    let execution = ExecutionRepo::create(
        &db,
        CreateExecution {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: Some(crate::ActorRef::Agent(agent_id.clone())),
            harness_session_id: None,
            role: "implementer".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            agent_message_id: None,
            last_activity_at: Some(now.to_rfc3339()),
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(executor_config_snapshot_json),
            workspace_id: None,
            created_at: now.to_rfc3339(),
            updated_at: now.to_rfc3339(),
        },
    )
    .await
    .expect("running execution");
    let issued_at = (now - chrono::Duration::minutes(14)).to_rfc3339();
    let original_expiry = (now + chrono::Duration::minutes(1)).to_rfc3339();
    let lease =
        WorkspaceLeaseRepo::issue(
            &db,
            CreateWorkspaceLease {
                id: new_uuid_v4(),
                project_id,
                task_id,
                work_unit_id: None,
                workspace_id: None,
                task_version: task.version,
                execution_id: execution.id,
                operation_idempotency_key: new_uuid_v4(),
                repository_binding_id: repo_id,
                base_ref: "main".to_owned(),
                role: "worker".to_owned(),
                capabilities_json: r#"["repository_write"]"#.to_owned(),
                assigned_principal_type: "agent".to_owned(),
                assigned_principal_id: agent_id.clone(),
                capability_profile_revision: "forge.capability-profile/v1".to_owned(),
                capability_profile_digest:
                    "sha256:eeb061a14ab862e1a7b16989ef637293ba538f46122ff28b30313d330dbae4a8"
                        .to_owned(),
                issuing_principal_type: "system".to_owned(),
                issuing_principal_id: "task-service-scheduler".to_owned(),
                issued_at: issued_at.clone(),
                expires_at: original_expiry,
                created_at: issued_at.clone(),
                updated_at: issued_at,
            },
        )
        .await
        .expect("lease issue");
    let renewed_expiry = (now + chrono::Duration::minutes(15)).to_rfc3339();
    let renewed = WorkspaceLeaseRepo::renew_active(
        &db,
        &now.to_rfc3339(),
        &(now + chrono::Duration::minutes(5)).to_rfc3339(),
        &renewed_expiry,
        10,
    )
    .await
    .expect("lease renewal");
    assert_eq!(renewed.len(), 1);
    assert_eq!(renewed[0].id, lease.id);
    assert_eq!(renewed[0].expires_at, renewed_expiry);
    assert_eq!(renewed[0].version, lease.version + 1);

    sqlx::query(
        "UPDATE task SET description = 'harmless metadata edit', version = version + 1 WHERE id = ?",
    )
    .bind(&renewed[0].task_id)
    .execute(db.pool())
    .await
    .expect("make a harmless Task revision");
    let retry_now = now + chrono::Duration::seconds(1);
    let renewed_after_task_edit = WorkspaceLeaseRepo::renew_active(
        &db,
        &retry_now.to_rfc3339(),
        &(now + chrono::Duration::minutes(20)).to_rfc3339(),
        &(now + chrono::Duration::minutes(30)).to_rfc3339(),
        10,
    )
    .await
    .expect("harmless Task edit does not invalidate the lease");
    assert_eq!(renewed_after_task_edit.len(), 1);

    let task_role_id: String =
        sqlx::query_scalar("SELECT id FROM task_role WHERE task_id = ? AND role = 'implementer'")
            .bind(&renewed[0].task_id)
            .fetch_one(db.pool())
            .await
            .expect("replacement TaskRole exists");
    let ended_at = now.to_rfc3339();
    sqlx::query(
        "UPDATE role_membership
         SET status = 'ended', ended_at = ?, updated_at = ?, version = version + 1
         WHERE task_role_id = ? AND actor_kind = 'agent' AND actor_id = ? AND status = 'active'",
    )
    .bind(&ended_at)
    .bind(&ended_at)
    .bind(&task_role_id)
    .bind(&agent_id)
    .execute(db.pool())
    .await
    .expect("end the authoritative role membership");
    let rejected = WorkspaceLeaseRepo::renew_active(
        &db,
        &(now + chrono::Duration::seconds(2)).to_rfc3339(),
        &(now + chrono::Duration::minutes(35)).to_rfc3339(),
        &(now + chrono::Duration::minutes(45)).to_rfc3339(),
        10,
    )
    .await
    .expect("authority change is skipped instead of poisoning the heartbeat pass");
    assert!(rejected.is_empty());

    // Ending the exact membership is sufficient to revoke authority; there is
    // no singleton assignment row that can restore it.
    let fallback_renewal = WorkspaceLeaseRepo::renew_active(
        &db,
        &(now + chrono::Duration::seconds(3)).to_rfc3339(),
        &(now + chrono::Duration::minutes(50)).to_rfc3339(),
        &(now + chrono::Duration::minutes(55)).to_rfc3339(),
        10,
    )
    .await
    .expect("ended membership keeps the heartbeat fail-closed");
    assert!(fallback_renewal.is_empty());
}

#[tokio::test]
async fn interactive_workspace_lease_uses_task_role_for_insert_and_renewal() {
    let db = sqlite_db().await;
    let (project_id, repo_id, role_agent_id) = seed_authorized_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "in_progress".to_owned(),
        "Interactive TaskRole lease",
    )
    .await;
    let task = TaskRepo::get_by_id(&db, &task_id, true)
        .await
        .expect("task loads")
        .expect("task exists");
    let role_now = now_rfc3339();
    let task_role = TaskRoleRepo::create(
        &db,
        CreateTaskRole {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            role: "implementer".to_owned(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            policy_json: "{}".to_owned(),
            created_at: role_now.clone(),
            updated_at: role_now.clone(),
        },
    )
    .await
    .expect("canonical TaskRole creates");
    RoleMembershipRepo::add(
        &db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: task_role.id.clone(),
            actor_kind: crate::ActorKind::Agent,
            actor_id: role_agent_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: role_now.clone(),
            updated_at: role_now.clone(),
        },
    )
    .await
    .expect("canonical TaskRole membership creates");
    let executor_config_snapshot_json =
        authorized_agent_execution_snapshot(&db, &role_agent_id).await;
    let now = chrono::Utc::now();
    let execution = ExecutionRepo::create(
        &db,
        CreateExecution {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            agent_id: Some(role_agent_id.clone()),
            actor_ref: Some(crate::ActorRef::Agent(role_agent_id.clone())),
            harness_session_id: None,
            role: "interactive".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            agent_message_id: None,
            last_activity_at: Some(now.to_rfc3339()),
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(executor_config_snapshot_json),
            workspace_id: None,
            created_at: now.to_rfc3339(),
            updated_at: now.to_rfc3339(),
        },
    )
    .await
    .expect("legacy interactive Execution runs");
    let make_lease = |id: String,
                      operation_idempotency_key: String,
                      task_version: i64,
                      issued_at: String,
                      expires_at: String| CreateWorkspaceLease {
        id,
        project_id: project_id.clone(),
        task_id: task_id.clone(),
        work_unit_id: None,
        workspace_id: None,
        task_version,
        execution_id: execution.id.clone(),
        operation_idempotency_key,
        repository_binding_id: repo_id.clone(),
        base_ref: "main".to_owned(),
        role: "worker".to_owned(),
        capabilities_json: r#"["repository_write"]"#.to_owned(),
        assigned_principal_type: "agent".to_owned(),
        assigned_principal_id: role_agent_id.clone(),
        capability_profile_revision: "forge.capability-profile/v1".to_owned(),
        capability_profile_digest:
            "sha256:eeb061a14ab862e1a7b16989ef637293ba538f46122ff28b30313d330dbae4a8".to_owned(),
        issuing_principal_type: "system".to_owned(),
        issuing_principal_id: "task-service-scheduler".to_owned(),
        issued_at: issued_at.clone(),
        expires_at,
        created_at: issued_at.clone(),
        updated_at: issued_at,
    };
    let initial_lease = WorkspaceLeaseRepo::issue(
        &db,
        make_lease(
            new_uuid_v4(),
            new_uuid_v4(),
            task.version,
            now.to_rfc3339(),
            (now + chrono::Duration::minutes(1)).to_rfc3339(),
        ),
    )
    .await
    .expect("canonical TaskRole and matching Execution Actor authorize lease");
    let ended_at = (now + chrono::Duration::seconds(1)).to_rfc3339();
    sqlx::query(
        "UPDATE role_membership
         SET status = 'ended', ended_at = ?, updated_at = ?, version = version + 1
         WHERE task_role_id = ? AND actor_kind = 'agent' AND actor_id = ? AND status = 'active'",
    )
    .bind(&ended_at)
    .bind(&ended_at)
    .bind(&task_role.id)
    .bind(&role_agent_id)
    .execute(db.pool())
    .await
    .expect("end the exact TaskRole membership");
    let renewed = WorkspaceLeaseRepo::renew_active(
        &db,
        &(now + chrono::Duration::seconds(2)).to_rfc3339(),
        &(now + chrono::Duration::minutes(5)).to_rfc3339(),
        &(now + chrono::Duration::minutes(15)).to_rfc3339(),
        10,
    )
    .await
    .expect("stale interactive lease ages out");
    assert!(renewed.is_empty());
    WorkspaceLeaseRepo::revoke(
        &db,
        &initial_lease.id,
        initial_lease.version,
        &(now + chrono::Duration::seconds(3)).to_rfc3339(),
    )
    .await
    .expect("legacy lease can be revoked");

    let current_task = TaskRepo::get_by_id(&db, &task_id, true)
        .await
        .expect("task reloads")
        .expect("task exists");
    let rejected_insert = WorkspaceLeaseRepo::issue(
        &db,
        make_lease(
            new_uuid_v4(),
            new_uuid_v4(),
            current_task.version,
            (now + chrono::Duration::seconds(4)).to_rfc3339(),
            (now + chrono::Duration::minutes(20)).to_rfc3339(),
        ),
    )
    .await;
    let error = rejected_insert.expect_err("SQLite rejects the stale interactive principal");
    assert!(error
        .to_string()
        .contains("Workspace lease Task is stale or lacks current TaskRole/Execution authority"));
}

async fn seed_terminal_session(
    db: &SqliteDb,
    task_id: &str,
    workspace_id: &str,
    user_id: &str,
    created_at: &str,
) -> crate::TerminalSession {
    TerminalSessionRepo::create_terminal_session(
        db,
        CreateTerminalSession {
            id: new_uuid_v4(),
            task_id: task_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            daemon_id: None,
            created_by_user_id: user_id.to_owned(),
            rows: 24,
            cols: 80,
            created_at: created_at.to_owned(),
        },
    )
    .await
    .expect("terminal session creates")
}

#[tokio::test]
async fn terminal_session_create_get_and_list_filters_running_and_ended() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let user_id = seed_user(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Terminal task",
    )
    .await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;

    let running = seed_terminal_session(
        &db,
        &task_id,
        &workspace_id,
        &user_id,
        "2026-05-20T00:00:00Z",
    )
    .await;
    let ended = seed_terminal_session(
        &db,
        &task_id,
        &workspace_id,
        &user_id,
        "2026-05-20T00:01:00Z",
    )
    .await;

    let running = TerminalSessionRepo::update_terminal_session_status(
        &db,
        &running.id,
        running.version,
        UpdateTerminalSessionStatus {
            status: TerminalSessionStatus::Running,
            started_at: Some("2026-05-20T00:00:01Z".to_owned()),
            last_activity_at: Some("2026-05-20T00:00:01Z".to_owned()),
            ended_at: None,
            pid: Some(100),
            exit_code: None,
            exit_signal: None,
            exit_reason: None,
        },
    )
    .await
    .expect("session starts running");
    let ended = TerminalSessionRepo::update_terminal_session_status(
        &db,
        &ended.id,
        ended.version,
        UpdateTerminalSessionStatus {
            status: TerminalSessionStatus::Exited,
            started_at: Some("2026-05-20T00:01:01Z".to_owned()),
            last_activity_at: Some("2026-05-20T00:01:05Z".to_owned()),
            ended_at: Some("2026-05-20T00:01:05Z".to_owned()),
            pid: Some(101),
            exit_code: Some(0),
            exit_signal: None,
            exit_reason: Some("process exited".to_owned()),
        },
    )
    .await
    .expect("session exits");

    let loaded = TerminalSessionRepo::get_terminal_session(&db, &running.id)
        .await
        .expect("session loads")
        .expect("session exists");
    assert_eq!(loaded.status, TerminalSessionStatus::Running);
    assert_eq!(loaded.pid, Some(100));

    let active = TerminalSessionRepo::list_terminal_sessions_for_task(&db, &task_id, false)
        .await
        .expect("active sessions list");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, running.id);

    let all = TerminalSessionRepo::list_terminal_sessions_for_task(&db, &task_id, true)
        .await
        .expect("all sessions list");
    assert_eq!(
        all.iter().map(|session| &session.id).collect::<Vec<_>>(),
        vec![&running.id, &ended.id,]
    );

    assert_eq!(
        TerminalSessionRepo::list_running_terminal_sessions_for_task(&db, &task_id)
            .await
            .expect("task running sessions list")
            .len(),
        1
    );
    assert_eq!(
        TerminalSessionRepo::list_running_terminal_sessions_for_user(&db, &user_id)
            .await
            .expect("user running sessions list")
            .len(),
        1
    );
    assert_eq!(
        TerminalSessionRepo::list_running_terminal_sessions_for_workspace(&db, &workspace_id)
            .await
            .expect("workspace running sessions list")
            .len(),
        1
    );
    assert_eq!(
        TerminalSessionRepo::list_all_running_terminal_sessions(&db)
            .await
            .expect("all running sessions list")
            .len(),
        1
    );
}

#[tokio::test]
async fn terminal_session_status_updates_increment_version() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let user_id = seed_user(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Terminal status",
    )
    .await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;
    let session = seed_terminal_session(
        &db,
        &task_id,
        &workspace_id,
        &user_id,
        "2026-05-20T01:00:00Z",
    )
    .await;

    assert_eq!(session.status, TerminalSessionStatus::Starting);
    assert_eq!(session.version, 1);

    let running = TerminalSessionRepo::update_terminal_session_status(
        &db,
        &session.id,
        session.version,
        UpdateTerminalSessionStatus {
            status: TerminalSessionStatus::Running,
            started_at: Some("2026-05-20T01:00:01Z".to_owned()),
            last_activity_at: Some("2026-05-20T01:00:02Z".to_owned()),
            ended_at: None,
            pid: Some(4242),
            exit_code: None,
            exit_signal: None,
            exit_reason: None,
        },
    )
    .await
    .expect("session transitions to running");
    assert_eq!(running.status, TerminalSessionStatus::Running);
    assert_eq!(running.version, 2);
    assert_eq!(running.pid, Some(4242));

    let exited = TerminalSessionRepo::update_terminal_session_status(
        &db,
        &running.id,
        running.version,
        UpdateTerminalSessionStatus {
            status: TerminalSessionStatus::Exited,
            started_at: running.started_at.clone(),
            last_activity_at: Some("2026-05-20T01:01:00Z".to_owned()),
            ended_at: Some("2026-05-20T01:01:00Z".to_owned()),
            pid: running.pid,
            exit_code: Some(0),
            exit_signal: None,
            exit_reason: Some("process exited".to_owned()),
        },
    )
    .await
    .expect("session transitions to exited");
    assert_eq!(exited.status, TerminalSessionStatus::Exited);
    assert_eq!(exited.version, 3);
    assert_eq!(exited.exit_code, Some(0));
    assert_eq!(exited.ended_at.as_deref(), Some("2026-05-20T01:01:00Z"));
}

#[tokio::test]
async fn terminal_session_size_update_touches_activity() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let user_id = seed_user(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Terminal resize",
    )
    .await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;
    let session = seed_terminal_session(
        &db,
        &task_id,
        &workspace_id,
        &user_id,
        "2026-05-20T02:00:00Z",
    )
    .await;

    let resized = TerminalSessionRepo::update_terminal_session_size(
        &db,
        &session.id,
        40,
        120,
        "2026-05-20T02:00:10Z",
    )
    .await
    .expect("session resizes");
    assert_eq!(resized.rows, 40);
    assert_eq!(resized.cols, 120);
    assert_eq!(
        resized.last_activity_at.as_deref(),
        Some("2026-05-20T02:00:10Z")
    );

    TerminalSessionRepo::touch_terminal_session_activity(&db, &session.id, "2026-05-20T02:00:20Z")
        .await
        .expect("session activity touches");
    let touched = TerminalSessionRepo::get_terminal_session(&db, &session.id)
        .await
        .expect("session loads")
        .expect("session exists");
    assert_eq!(
        touched.last_activity_at.as_deref(),
        Some("2026-05-20T02:00:20Z")
    );
}

#[tokio::test]
async fn terminal_session_status_update_detects_version_conflict() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let user_id = seed_user(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Terminal conflict",
    )
    .await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;
    let session = seed_terminal_session(
        &db,
        &task_id,
        &workspace_id,
        &user_id,
        "2026-05-20T03:00:00Z",
    )
    .await;

    TerminalSessionRepo::update_terminal_session_status(
        &db,
        &session.id,
        session.version,
        UpdateTerminalSessionStatus {
            status: TerminalSessionStatus::Running,
            started_at: Some("2026-05-20T03:00:01Z".to_owned()),
            last_activity_at: Some("2026-05-20T03:00:01Z".to_owned()),
            ended_at: None,
            pid: Some(500),
            exit_code: None,
            exit_signal: None,
            exit_reason: None,
        },
    )
    .await
    .expect("session starts running");

    let stale = TerminalSessionRepo::update_terminal_session_status(
        &db,
        &session.id,
        session.version,
        UpdateTerminalSessionStatus {
            status: TerminalSessionStatus::Exited,
            started_at: Some("2026-05-20T03:00:01Z".to_owned()),
            last_activity_at: Some("2026-05-20T03:00:02Z".to_owned()),
            ended_at: Some("2026-05-20T03:00:02Z".to_owned()),
            pid: Some(500),
            exit_code: Some(0),
            exit_signal: None,
            exit_reason: None,
        },
    )
    .await;
    assert!(matches!(stale, Err(DbError::VersionConflict)));
}

#[tokio::test]
async fn terminal_sessions_cascade_when_workspace_is_deleted() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let user_id = seed_user(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Terminal cascade",
    )
    .await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;
    let session = seed_terminal_session(
        &db,
        &task_id,
        &workspace_id,
        &user_id,
        "2026-05-20T04:00:00Z",
    )
    .await;

    WorkspaceRepo::delete(&db, &workspace_id)
        .await
        .expect("workspace deletes");

    assert!(TerminalSessionRepo::get_terminal_session(&db, &session.id)
        .await
        .expect("session lookup succeeds")
        .is_none());
    assert!(
        TerminalSessionRepo::list_terminal_sessions_for_task(&db, &task_id, true)
            .await
            .expect("sessions list")
            .is_empty()
    );
}

async fn seed_ordered_task(
    db: &SqliteDb,
    project_id: &str,
    repo_id: &str,
    parent_task_id: Option<&str>,
    subtask_order: Option<i64>,
    title: &str,
    created_at: &str,
) -> Task {
    TaskRepo::create(
        db,
        CreateTask {
            id: new_uuid_v4(),
            project_id: project_id.to_owned(),
            repo_id: Some(repo_id.to_owned()),
            repositories: Vec::new(),
            parent_task_id: parent_task_id.map(str::to_owned),
            subtask_order,
            title: title.to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            merge_config: None,
            created_at: created_at.to_owned(),
            updated_at: created_at.to_owned(),
        },
    )
    .await
    .expect("ordered task creates")
}

#[tokio::test]
async fn task_list_hides_cancelled_by_default() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let visible_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_owned(),
        "Visible",
    )
    .await;
    let cancelled_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "cancelled".to_owned(),
        "Cancelled",
    )
    .await;

    let default_page = TaskRepo::list(
        &db,
        TaskListQuery {
            project_id: project_id.clone(),
            q: None,
            lifecycle_states: Vec::new(),
            agent_ids: Vec::new(),
            assignee_types: Vec::new(),
            assignee_ids: Vec::new(),
            priority: None,
            include_cancelled: false,
            include_deleted: false,
            page: page(10),
        },
    )
    .await
    .expect("default Task list loads");
    assert_eq!(
        default_page
            .items
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        vec![visible_id.as_str()]
    );

    let including_cancelled = TaskRepo::list(
        &db,
        TaskListQuery {
            project_id,
            q: None,
            lifecycle_states: Vec::new(),
            agent_ids: vec![agent_id],
            assignee_types: Vec::new(),
            assignee_ids: Vec::new(),
            priority: None,
            include_cancelled: true,
            include_deleted: false,
            page: page(10),
        },
    )
    .await
    .expect("cancelled Tasks list loads");
    let listed = including_cancelled
        .items
        .iter()
        .map(|task| task.id.as_str())
        .collect::<Vec<_>>();
    assert!(listed.contains(&visible_id.as_str()));
    assert!(listed.contains(&cancelled_id.as_str()));
}

#[tokio::test]
async fn task_list_filters_by_user_assignee() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let user_id = seed_user(&db).await;
    let human_task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Human task",
    )
    .await;
    let agent_task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_owned(),
        "Agent task",
    )
    .await;
    let task_role_id = new_uuid_v4();
    TaskRoleRepo::create(
        &db,
        CreateTaskRole {
            id: task_role_id.clone(),
            task_id: human_task_id.clone(),
            role: "implementer".to_owned(),
            coordination_mode: None,
            policy_json: "{}".to_owned(),
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .unwrap();
    RoleMembershipRepo::add(
        &db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id,
            actor_kind: ActorKind::Human,
            actor_id: user_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    )
    .await
    .unwrap();

    let user_page = TaskRepo::list(
        &db,
        TaskListQuery {
            project_id: project_id.clone(),
            q: None,
            lifecycle_states: Vec::new(),
            agent_ids: Vec::new(),
            assignee_types: vec!["user".to_owned()],
            assignee_ids: Vec::new(),
            priority: None,
            include_cancelled: false,
            include_deleted: false,
            page: page(10),
        },
    )
    .await
    .unwrap();
    assert_eq!(user_page.items.len(), 1);
    assert_eq!(user_page.items[0].id, human_task_id);

    let human_page = TaskRepo::list(
        &db,
        TaskListQuery {
            project_id,
            q: None,
            lifecycle_states: Vec::new(),
            agent_ids: Vec::new(),
            assignee_types: vec!["user".to_owned()],
            assignee_ids: vec![user_id],
            priority: None,
            include_cancelled: false,
            include_deleted: false,
            page: page(10),
        },
    )
    .await
    .unwrap();
    assert_eq!(human_page.items.len(), 1);
    assert_eq!(human_page.items[0].id, human_task_id);
    assert_ne!(human_page.items[0].id, agent_task_id);
}

#[tokio::test]
async fn task_list_filters_by_search_query() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let alpha_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Alpha release",
    )
    .await;
    let description_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Description only",
    )
    .await;
    let percent_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "100% literal",
    )
    .await;
    let wildcard_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "100x wildcard",
    )
    .await;
    seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Beta rollout",
    )
    .await;

    let description_task = TaskRepo::get_by_id(&db, &description_id, false)
        .await
        .expect("task loads")
        .expect("task exists");
    TaskRepo::update(
        &db,
        UpdateTask {
            id: description_id.clone(),
            expected_version: description_task.version,
            title: None,
            description: Some(Some("Needle lives in this description".to_owned())),
            priority: None,
            merge_config: None,
            error_annotation: None,
            blocked_json: None,
            failed_json: None,
            parent_task_id: None,
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("description updates");

    let title_page = TaskRepo::list(
        &db,
        TaskListQuery {
            project_id: project_id.clone(),
            q: Some("release".to_owned()),
            lifecycle_states: Vec::new(),
            agent_ids: Vec::new(),
            assignee_types: Vec::new(),
            assignee_ids: Vec::new(),
            priority: None,
            include_cancelled: false,
            include_deleted: false,
            page: page(10),
        },
    )
    .await
    .expect("search by title");
    assert_eq!(title_page.items.len(), 1);
    assert_eq!(title_page.items[0].id, alpha_id);

    let description_page = TaskRepo::list(
        &db,
        TaskListQuery {
            project_id: project_id.clone(),
            q: Some("needle".to_owned()),
            lifecycle_states: Vec::new(),
            agent_ids: Vec::new(),
            assignee_types: Vec::new(),
            assignee_ids: Vec::new(),
            priority: None,
            include_cancelled: false,
            include_deleted: false,
            page: page(10),
        },
    )
    .await
    .expect("search by description");
    assert_eq!(description_page.items.len(), 1);
    assert_eq!(description_page.items[0].id, description_id);

    let literal_page = TaskRepo::list(
        &db,
        TaskListQuery {
            project_id,
            q: Some("100%".to_owned()),
            lifecycle_states: Vec::new(),
            agent_ids: Vec::new(),
            assignee_types: Vec::new(),
            assignee_ids: Vec::new(),
            priority: None,
            include_cancelled: false,
            include_deleted: false,
            page: page(10),
        },
    )
    .await
    .expect("search escapes wildcards");
    assert_eq!(literal_page.items.len(), 1);
    assert_eq!(literal_page.items[0].id, percent_id);
    assert_ne!(literal_page.items[0].id, wildcard_id);
}

#[tokio::test]
async fn pr8_validation_run_evidence_and_report_are_exact_atomic_and_actor_free() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "in_progress".to_owned(),
        "ValidationRun provenance",
    )
    .await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;

    let columns = sqlx::query("PRAGMA table_info(validation_run)")
        .fetch_all(db.pool())
        .await
        .expect("ValidationRun columns read")
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    for forbidden in [
        "actor_id",
        "actor_kind",
        "agent_id",
        "role",
        "harness_session_id",
    ] {
        assert!(!columns.iter().any(|column| column == forbidden));
    }
    for table in [
        "legacy_review_artifact_migration",
        "legacy_ci_validation_migration",
    ] {
        let exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
        )
        .bind(table)
        .fetch_one(db.pool())
        .await
        .expect("legacy/audit table lookup");
        assert_eq!(exists, 1, "{table} retains migration provenance");
    }
    for table in ["review", "review_evidence_bundle"] {
        let exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
        )
        .bind(table)
        .fetch_one(db.pool())
        .await
        .expect("retired Review storage lookup");
        assert_eq!(exists, 0, "{table} is physically retired");
    }
    for table in [
        "legacy_review_artifact_migration",
        "legacy_ci_validation_migration",
    ] {
        let source_fks: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM pragma_foreign_key_list('{table}') WHERE \"from\" = 'review_id'"
        ))
        .fetch_one(db.pool())
        .await
        .expect("Review source-FK count loads");
        assert_eq!(source_fks, 0, "{table} remains detached from Review");
    }

    let started_at = now_rfc3339();
    let finished_at = now_rfc3339();
    let run_id = new_uuid_v4();
    let config_summary_json = r#"{"shell":"bash -c","environment_digest":"environment-hash"}"#;
    let config_digest = hex::encode(sha2::Sha256::digest(config_summary_json.as_bytes()));
    let snapshot_digest = "a".repeat(64);
    let command = "cargo test -p focused-fixture";
    let idempotency_key = "validation-run-key-pr8".to_owned();
    let input = CreateValidationRun {
        id: run_id.clone(),
        task_id: task_id.clone(),
        work_unit_id: None,
        caused_by_execution_id: None,
        check_identity: "ci:0:fixture".to_owned(),
        command: command.to_owned(),
        config_summary_json: config_summary_json.to_owned(),
        config_digest: config_digest.clone(),
        workspace_id: workspace_id.clone(),
        commit_sha: "b".repeat(40),
        workspace_snapshot_digest: snapshot_digest.clone(),
        idempotency_key: idempotency_key.clone(),
        catalog_check_id: None,
        definition_digest: None,
        run_origin: crate::ValidationRunOrigin::LegacyCommand,
        check_request_id: None,
        started_at: started_at.clone(),
        created_at: started_at.clone(),
        updated_at: started_at.clone(),
    };
    let start_event = CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "validation_run.started".to_owned(),
        entity_type: "validation_run".to_owned(),
        entity_id: run_id.clone(),
        actor_type: "system".to_owned(),
        actor_id: None,
        scope_type: "task".to_owned(),
        scope_id: task_id.clone(),
        correlation_id: run_id.clone(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some("validation-run-started:pr8-fixture".to_owned()),
        payload_json: serde_json::json!({"validation_run_id": run_id}).to_string(),
        created_at: started_at.clone(),
    };
    let started = ValidationRunRepo::start_validation_run(&db, input.clone(), start_event.clone())
        .await
        .expect("ValidationRun starts with its event");
    assert_eq!(started.validation_run.status, ValidationRunStatus::Running);
    assert!(started.event.is_some());
    let replayed = ValidationRunRepo::start_validation_run(&db, input.clone(), start_event)
        .await
        .expect("same identity start is idempotent");
    assert_eq!(replayed.validation_run.id, run_id);
    assert!(replayed.event.is_none());

    let claim_owner = new_uuid_v4();
    assert!(ValidationRunRepo::claim_validation_run(
        &db,
        &run_id,
        &claim_owner,
        &started_at,
        "9999-01-01T00:00:00Z",
    )
    .await
    .expect("run lease claimed"));
    let evidence_id = new_uuid_v4();
    let evidence_json = serde_json::json!({
        "validation_run_id": run_id,
        "task_id": task_id,
        "check_identity": input.check_identity,
        "command": command,
        "config_digest": config_digest,
        "workspace_id": workspace_id,
        "commit_sha": input.commit_sha,
        "workspace_snapshot_digest": snapshot_digest,
        "status": "passed",
        "exit_code": 0,
        "started_at": started_at,
        "finished_at": finished_at,
        "stdout_tail": "PASS",
        "stderr_tail": "",
    })
    .to_string();
    let evidence = CreateEvidence {
        id: evidence_id.clone(),
        task_id: task_id.clone(),
        validation_run_id: run_id.clone(),
        evidence_key: "check:0".to_owned(),
        kind: "deterministic_check_output".to_owned(),
        digest: hex::encode(sha2::Sha256::digest(evidence_json.as_bytes())),
        content_json: evidence_json,
        created_at: finished_at.clone(),
    };
    let report_content = serde_json::json!({
        "kind": "validation_report",
        "validation_run_id": run_id,
        "task_id": task_id,
        "check_identity": input.check_identity,
        "workspace_id": workspace_id,
        "commit_sha": input.commit_sha,
        "workspace_snapshot_digest": snapshot_digest,
        "status": "passed",
        "exit_code": 0,
        "evidence_ids": [evidence_id],
    })
    .to_string();
    let report = CreateValidationRunArtifact {
        id: new_uuid_v4(),
        task_id: task_id.clone(),
        validation_run_id: run_id.clone(),
        digest: hex::encode(sha2::Sha256::digest(report_content.as_bytes())),
        content: report_content,
        metadata_json: serde_json::json!({"validation_run_id": run_id}).to_string(),
        created_at: finished_at.clone(),
    };
    let report_id = report.id.clone();
    let event = |event_type: &str, entity_type: &str, entity_id: &str, dedupe_key: &str| {
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: event_type.to_owned(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.to_owned(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: task_id.clone(),
            correlation_id: run_id.clone(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some(dedupe_key.to_owned()),
            payload_json: serde_json::json!({"validation_run_id": run_id}).to_string(),
            created_at: finished_at.clone(),
        }
    };
    let finish = FinishValidationRun {
        id: run_id.clone(),
        claim_owner,
        status: ValidationRunStatus::Passed,
        exit_code: Some(0),
        finished_at: finished_at.clone(),
        logs_ref: format!("validation-evidence://{evidence_id}"),
        evidence: vec![evidence],
        validation_report: Some(report),
        events: vec![
            event(
                "validation_run.completed",
                "validation_run",
                &run_id,
                "validation-run-terminal:pr8-fixture",
            ),
            event(
                "evidence.created",
                "evidence",
                &evidence_id,
                "evidence-created:pr8-fixture",
            ),
            event(
                "artifact.created",
                "artifact",
                &report_id,
                "validation-report-created:pr8-fixture",
            ),
        ],
    };
    let completed = ValidationRunRepo::finish_validation_run(&db, finish.clone())
        .await
        .expect("terminal run, Evidence, report, and events commit together");
    assert_eq!(completed.validation_run.status, ValidationRunStatus::Passed);
    assert_eq!(completed.validation_run.exit_code, Some(0));
    assert_eq!(completed.evidence.len(), 1);
    assert_eq!(completed.events.len(), 3);
    let report = completed
        .validation_report
        .expect("validation report exists");
    assert!(matches!(
        report.producer,
        crate::ArtifactProducer::ValidationRun { validation_run_id } if validation_run_id == run_id
    ));
    let replayed = ValidationRunRepo::finish_validation_run(&db, finish.clone())
        .await
        .expect("terminal retry reuses exact Evidence and report");
    assert_eq!(replayed.validation_run.id, run_id);
    assert!(replayed.events.is_empty());
    let mut conflicting = finish;
    conflicting.logs_ref = "validation-evidence://different".to_owned();
    assert!(ValidationRunRepo::finish_validation_run(&db, conflicting)
        .await
        .is_err());

    let other_task = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "in_progress".to_owned(),
        "Cross-Task check fixture",
    )
    .await;
    let other_workspace = seed_workspace_for_task(&db, &other_task, &repo_id).await;
    let mut cross_task_input = input;
    cross_task_input.id = new_uuid_v4();
    cross_task_input.task_id = other_task.clone();
    cross_task_input.workspace_id = other_workspace;
    cross_task_input.idempotency_key = "validation-run-cross-task".to_owned();
    let cross_task_run_id = cross_task_input.id.clone();
    let _cross_task_start = ValidationRunRepo::start_validation_run(
        &db,
        cross_task_input.clone(),
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "validation_run.started".to_owned(),
            entity_type: "validation_run".to_owned(),
            entity_id: cross_task_run_id.clone(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: other_task.clone(),
            correlation_id: cross_task_run_id.clone(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now_rfc3339(),
        },
    )
    .await
    .expect("same-Task run starts");
    let claim_owner = new_uuid_v4();
    assert!(ValidationRunRepo::claim_validation_run(
        &db,
        &cross_task_run_id,
        &claim_owner,
        &started_at,
        "9999-01-01T00:00:00Z",
    )
    .await
    .expect("same-Task run lease claimed"));
    let cross_task_evidence = CreateEvidence {
        id: new_uuid_v4(),
        task_id: task_id.clone(),
        validation_run_id: cross_task_run_id.clone(),
        evidence_key: "check:0".to_owned(),
        kind: "deterministic_check_output".to_owned(),
        content_json: "{}".to_owned(),
        digest: "c".repeat(64),
        created_at: finished_at.clone(),
    };
    let error = ValidationRunRepo::finish_validation_run(
        &db,
        FinishValidationRun {
            id: cross_task_run_id.clone(),
            claim_owner,
            status: ValidationRunStatus::Failed,
            exit_code: Some(1),
            finished_at,
            logs_ref: "validation-evidence://cross-task".to_owned(),
            evidence: vec![cross_task_evidence],
            validation_report: None,
            events: Vec::new(),
        },
    )
    .await
    .expect_err("cross-Task Evidence is rejected");
    assert!(matches!(error, DbError::Check(_)));
    assert_eq!(
        ValidationRunRepo::get_validation_run(&db, &cross_task_run_id)
            .await
            .expect("run lookup succeeds")
            .expect("run retained")
            .status,
        ValidationRunStatus::Running,
    );
}

#[tokio::test]
async fn pr8_review_report_is_exact_human_execution_output_before_completion() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "review".to_owned(),
        "Human ReviewReport provenance",
    )
    .await;
    let user_id = new_uuid_v4();
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO user (id, email, password_hash, display_name, created_at, updated_at)
         VALUES (?, ?, 'test', 'Human reviewer', ?, ?)",
    )
    .bind(&user_id)
    .bind(format!("{user_id}@example.test"))
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("Human Actor persists");
    seed_pr8_human_reviewer_role(&db, &task_id, &user_id).await;
    let execution_id = new_uuid_v4();
    let execution = ExecutionRepo::create(
        &db,
        CreateExecution {
            id: execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: None,
            actor_ref: Some(crate::ActorRef::Human(user_id.clone())),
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
            before_sha: Some("aaaaaaa000000000000000000000000000000000".to_owned()),
            after_sha: Some("bbbbbbb000000000000000000000000000000000".to_owned()),
            error: None,
            executor_config_snapshot_json: None,
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Human reviewer Execution creates without Agent or HarnessSession");
    assert_eq!(execution.actor_ref(), Some(crate::ActorRef::Human(user_id)));
    assert!(execution.harness_session_id.is_none());

    let artifact_id = new_uuid_v4();
    let content = serde_json::json!({
        "kind": "review_report",
        "verdict": "pass",
        "criteria": ["correctness"],
        "summary": "The exact subject satisfies the criteria.",
        "findings": [],
        "questions": [],
        "evidence_considered": [],
        "subject": {
            "task_id": task_id,
            "review_execution_id": execution_id,
            "workspace_id": null,
            "base_commit_sha": execution.before_sha,
            "head_commit_sha": execution.after_sha,
            "workspace_snapshot_digest": null,
        }
    })
    .to_string();
    let digest = hex::encode(sha2::Sha256::digest(content.as_bytes()));
    let mut tx = db
        .pool()
        .begin()
        .await
        .expect("Artifact transaction begins");
    sqlx::query(
        "INSERT INTO artifact_execution_producer (artifact_id, execution_id, task_id)
         VALUES (?, ?, ?)",
    )
    .bind(&artifact_id)
    .bind(&execution_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await
    .expect("exact Execution producer binds first");
    sqlx::query(
        "INSERT INTO execution_artifact_output
         (execution_id, artifact_id, task_id, kind, digest, created_at)
         VALUES (?, ?, ?, 'review_report', ?, ?)",
    )
    .bind(&execution_id)
    .bind(&artifact_id)
    .bind(&task_id)
    .bind(&digest)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .expect("one exact ReviewReport output identity binds");
    sqlx::query(
        "INSERT INTO artifact
         (id, task_id, kind, storage_kind, content, content_ref, metadata_json, digest, created_at)
         VALUES (?, ?, 'review_report', 'inline', ?, NULL, '{}', ?, ?)",
    )
    .bind(&artifact_id)
    .bind(&task_id)
    .bind(&content)
    .bind(&digest)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .expect("ReviewReport content matches exact Human producer and subject");
    tx.commit().await.expect("ReviewReport writes commit");

    assert!(ExecutionRepo::update(
        &db,
        UpdateExecution {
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
            after_sha: None,
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .is_ok());
    let report = crate::CollaborationRepo::get_execution_artifact_output(
        &db,
        &execution_id,
        crate::ArtifactKind::ReviewReport,
    )
    .await
    .expect("ReviewReport producer lookup succeeds")
    .expect("exact ReviewReport exists");
    assert!(matches!(
        report.producer,
        crate::ArtifactProducer::Execution { execution_id: producer, actor: crate::ActorRef::Human(_) }
            if producer == execution_id
    ));

    let no_report_id = new_uuid_v4();
    ExecutionRepo::create(
        &db,
        CreateExecution {
            id: no_report_id.clone(),
            task_id: task_id.clone(),
            agent_id: None,
            actor_ref: execution.actor_ref(),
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
    )
    .await
    .expect("second Human reviewer Execution creates");
    let completed_without_report = ExecutionRepo::update(
        &db,
        UpdateExecution {
            id: no_report_id.clone(),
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
            updated_at: now,
        },
    )
    .await;
    assert!(completed_without_report.is_err());
    assert_eq!(
        ExecutionRepo::get_by_id(&db, &no_report_id)
            .await
            .expect("Execution lookup succeeds")
            .expect("Execution remains persisted")
            .status,
        ExecutionStatus::Running
    );
}

#[tokio::test]
async fn pr8_review_subject_is_immutable_and_report_digest_must_match() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "review".to_owned(),
        "Immutable Review subject",
    )
    .await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;
    let user_id = new_uuid_v4();
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO user (id, email, password_hash, display_name, created_at, updated_at)
         VALUES (?, ?, 'test', 'Human reviewer', ?, ?)",
    )
    .bind(&user_id)
    .bind(format!("{user_id}@example.test"))
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("Human Actor persists");
    let (_, _membership_id) = seed_pr8_human_reviewer_role(&db, &task_id, &user_id).await;

    let execution_id = new_uuid_v4();
    let base_sha = "aaaaaaa000000000000000000000000000000000";
    let head_sha = "bbbbbbb000000000000000000000000000000000";
    let write = ExecutionRepo::create_human_review_execution_with_subject(
        &db,
        CreateExecution {
            id: execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: None,
            actor_ref: Some(crate::ActorRef::Human(user_id.clone())),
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
            before_sha: Some(base_sha.to_owned()),
            after_sha: Some(head_sha.to_owned()),
            error: None,
            executor_config_snapshot_json: None,
            workspace_id: Some(workspace_id.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        crate::CreateReviewExecutionSubject {
            execution_id: execution_id.clone(),
            task_id: task_id.clone(),
            workspace_id: workspace_id.clone(),
            base_commit_sha: base_sha.to_owned(),
            head_commit_sha: head_sha.to_owned(),
            workspace_snapshot_digest: "a".repeat(64),
            created_at: now.clone(),
        },
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.started".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: execution_id.clone(),
            actor_type: "human".to_owned(),
            actor_id: Some(user_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: task_id.clone(),
            correlation_id: execution_id.clone(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some(format!("human-review-execution-started:{execution_id}")),
            payload_json: "{}".to_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("Human Execution and immutable subject commit together");
    assert_eq!(write.subject.workspace_id, workspace_id);

    let immutable_update = sqlx::query(
        "UPDATE review_execution_subject SET workspace_snapshot_digest = ? WHERE execution_id = ?",
    )
    .bind("b".repeat(64))
    .bind(&execution_id)
    .execute(db.pool())
    .await;
    assert!(immutable_update.is_err(), "subject updates are rejected");
    let diverged_execution = sqlx::query("UPDATE execution SET after_sha = ? WHERE id = ?")
        .bind("c".repeat(40))
        .bind(&execution_id)
        .execute(db.pool())
        .await;
    assert!(
        diverged_execution.is_err(),
        "Execution cannot diverge from subject"
    );
    let delete_outside_teardown =
        sqlx::query("DELETE FROM review_execution_subject WHERE execution_id = ?")
            .bind(&execution_id)
            .execute(db.pool())
            .await;
    assert!(
        delete_outside_teardown.is_err(),
        "subject deletion is rejected outside Project teardown"
    );

    let report_content = |snapshot: &str| {
        serde_json::json!({
            "kind": "review_report",
            "verdict": "pass",
            "criteria": [],
            "summary": "The exact Workspace subject passes.",
            "findings": [],
            "questions": [],
            "evidence_considered": [],
            "subject": {
                "task_id": task_id.clone(),
                "review_execution_id": execution_id.clone(),
                "workspace_id": workspace_id.clone(),
                "base_commit_sha": base_sha,
                "head_commit_sha": head_sha,
                "workspace_snapshot_digest": snapshot,
            }
        })
        .to_string()
    };
    let wrong_digest = report_content(&"b".repeat(64));
    assert!(insert_pr8_review_report(
        &db,
        &execution_id,
        &task_id,
        &now,
        &new_uuid_v4(),
        &wrong_digest,
    )
    .await
    .is_err());
    assert!(
        ExecutionRepo::get_review_execution_subject(&db, &execution_id)
            .await
            .expect("subject lookup succeeds")
            .is_some()
    );
    let exact_report = report_content(&"a".repeat(64));
    insert_pr8_review_report(
        &db,
        &execution_id,
        &task_id,
        &now,
        &new_uuid_v4(),
        &exact_report,
    )
    .await
    .expect("report with the exact frozen digest is accepted");
    ExecutionRepo::update(
        &db,
        UpdateExecution {
            id: execution_id,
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
            updated_at: now,
        },
    )
    .await
    .expect("Review Execution completes with its exact report");
    ProjectRepo::delete(&db, &project_id, None)
        .await
        .expect("Project teardown removes the immutable Review subject");
}

#[tokio::test]
async fn pr8_human_review_writes_recheck_authority_inside_their_transactions() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "review".to_owned(),
        "Transactional Human reviewer authority",
    )
    .await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;
    let user_id = seed_user(&db).await;
    let (_, membership_id) = seed_pr8_human_reviewer_role(&db, &task_id, &user_id).await;
    let now = now_rfc3339();

    let report_execution_id = new_uuid_v4();
    let (execution_input, subject_input, start_event) = pr8_human_review_start_inputs(
        &task_id,
        &user_id,
        &workspace_id,
        &report_execution_id,
        &now,
    );
    let started = ExecutionRepo::create_human_review_execution_with_subject(
        &db,
        execution_input,
        subject_input,
        start_event,
    )
    .await
    .expect("active RoleMembership authorizes the exact Human Review start");
    assert!(
        ExecutionRepo::get_review_execution_subject(&db, &report_execution_id)
            .await
            .expect("frozen subject lookup succeeds")
            .is_some()
    );

    RoleMembershipRepo::update(
        &db,
        UpdateRoleMembership {
            id: membership_id.clone(),
            expected_version: 1,
            status: RoleMembershipStatus::Suspended,
            updated_at: now.clone(),
            ended_at: None,
        },
    )
    .await
    .expect("reviewer authority is revoked after the service-level check");

    let evidence_id = "evidence-existing-but-unpinned".to_owned();
    let artifact_input_id = "artifact-existing-but-unpinned".to_owned();
    let report_id = new_uuid_v4();
    let subject = started.subject;
    let report_content = serde_json::json!({
        "kind": "review_report",
        "verdict": "pass",
        "criteria": [],
        "summary": "Exact report",
        "findings": [],
        "questions": [],
        "evidence_considered": [
            {"evidence_id": evidence_id},
            {"artifact_id": artifact_input_id},
        ],
        "subject": {
            "task_id": task_id,
            "review_execution_id": report_execution_id,
            "workspace_id": workspace_id,
            "base_commit_sha": subject.base_commit_sha,
            "head_commit_sha": subject.head_commit_sha,
            "workspace_snapshot_digest": subject.workspace_snapshot_digest,
        }
    })
    .to_string();
    let report_digest = hex::encode(sha2::Sha256::digest(report_content.as_bytes()));
    let report_event = CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "artifact.created".to_owned(),
        entity_type: "artifact".to_owned(),
        entity_id: report_id.clone(),
        actor_type: "human".to_owned(),
        actor_id: Some(user_id.clone()),
        scope_type: "task".to_owned(),
        scope_id: task_id.clone(),
        correlation_id: report_execution_id.clone(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some(format!("artifact-created:{report_id}")),
        payload_json: "{}".to_owned(),
        created_at: now.clone(),
    };
    let report_write = crate::CollaborationRepo::create_review_report_with_inputs(
        &db,
        crate::CreateArtifact {
            id: report_id.clone(),
            task_id: task_id.clone(),
            kind: crate::ArtifactKind::ReviewReport,
            storage_kind: crate::ArtifactStorageKind::Inline,
            content: Some(report_content),
            content_ref: None,
            metadata_json: "{}".to_owned(),
            digest: Some(report_digest),
            producer_execution_id: report_execution_id.clone(),
            created_at: now.clone(),
        },
        vec![evidence_id],
        vec![artifact_input_id],
        report_event,
    )
    .await
    .expect_err("revoked Human authority blocks a new ReviewReport inside its transaction");
    assert!(matches!(
        report_write,
        DbError::Check(message) if message.contains("current authoritative reviewer membership")
    ));
    assert!(crate::CollaborationRepo::get_execution_artifact_output(
        &db,
        &report_execution_id,
        crate::ArtifactKind::ReviewReport,
    )
    .await
    .expect("ReviewReport lookup succeeds")
    .is_none());
    assert!(
        crate::ValidationRunRepo::list_execution_evidence_inputs(&db, &report_execution_id)
            .await
            .expect("Evidence pin lookup succeeds")
            .is_empty()
    );
    assert!(
        crate::CollaborationRepo::list_execution_artifact_inputs(&db, &report_execution_id)
            .await
            .expect("Artifact pin lookup succeeds")
            .is_empty()
    );
    let artifact_event_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_event
         WHERE event_type = 'artifact.created' AND entity_id = ?",
    )
    .bind(&report_id)
    .fetch_one(db.pool())
    .await
    .expect("Report event lookup succeeds");
    assert_eq!(artifact_event_count, 0);

    let generic_report_id = new_uuid_v4();
    let generic_report_content = serde_json::json!({
        "kind": "review_report",
        "verdict": "pass",
        "criteria": [],
        "summary": "Generic Human output must also recheck authority",
        "findings": [],
        "questions": [],
        "evidence_considered": [],
        "subject": {
            "task_id": task_id,
            "review_execution_id": report_execution_id,
            "workspace_id": workspace_id,
            "base_commit_sha": subject.base_commit_sha,
            "head_commit_sha": subject.head_commit_sha,
            "workspace_snapshot_digest": subject.workspace_snapshot_digest,
        }
    })
    .to_string();
    let generic_report_digest =
        hex::encode(sha2::Sha256::digest(generic_report_content.as_bytes()));
    let generic_report_event = CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "artifact.created".to_owned(),
        entity_type: "artifact".to_owned(),
        entity_id: generic_report_id.clone(),
        actor_type: "human".to_owned(),
        actor_id: Some(user_id.clone()),
        scope_type: "task".to_owned(),
        scope_id: task_id.clone(),
        correlation_id: report_execution_id.clone(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some(format!("artifact-created:{generic_report_id}")),
        payload_json: "{}".to_owned(),
        created_at: now.clone(),
    };
    let generic_write = crate::CollaborationRepo::create_execution_artifact_output(
        &db,
        crate::CreateArtifact {
            id: generic_report_id.clone(),
            task_id: task_id.clone(),
            kind: crate::ArtifactKind::ReviewReport,
            storage_kind: crate::ArtifactStorageKind::Inline,
            content: Some(generic_report_content),
            content_ref: None,
            metadata_json: serde_json::json!({
                "schema_version": 1,
                "review_execution_id": report_execution_id,
            })
            .to_string(),
            digest: Some(generic_report_digest),
            producer_execution_id: report_execution_id.clone(),
            created_at: now.clone(),
        },
        generic_report_event,
    )
    .await
    .expect_err("generic ReviewReport output also enforces current Human authority");
    assert!(matches!(
        generic_write,
        DbError::Check(message) if message.contains("current authoritative reviewer membership")
    ));
    assert!(crate::CollaborationRepo::get_execution_artifact_output(
        &db,
        &report_execution_id,
        crate::ArtifactKind::ReviewReport,
    )
    .await
    .expect("generic ReviewReport lookup succeeds")
    .is_none());

    let rejected_execution_id = new_uuid_v4();
    let (execution_input, subject_input, start_event) = pr8_human_review_start_inputs(
        &task_id,
        &user_id,
        &workspace_id,
        &rejected_execution_id,
        &now,
    );
    let creation_write = ExecutionRepo::create_human_review_execution_with_subject(
        &db,
        execution_input,
        subject_input,
        start_event,
    )
    .await
    .expect_err("replacement TaskRole blocks Human review after membership revocation");
    assert!(matches!(
        creation_write,
        DbError::Check(message) if message.contains("current authoritative reviewer membership")
    ));
    assert!(ExecutionRepo::get_by_id(&db, &rejected_execution_id)
        .await
        .expect("rejected Execution lookup succeeds")
        .is_none());
    assert!(
        ExecutionRepo::get_review_execution_subject(&db, &rejected_execution_id)
            .await
            .expect("rejected subject lookup succeeds")
            .is_none()
    );
    let started_event_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_event
         WHERE event_type = 'execution.started' AND entity_id = ?",
    )
    .bind(&rejected_execution_id)
    .fetch_one(db.pool())
    .await
    .expect("rejected start event lookup succeeds");
    assert_eq!(started_event_count, 0);

    let legacy_task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "review".to_owned(),
        "Legacy-only Human reviewer authority",
    )
    .await;
    let legacy_workspace_id = seed_workspace_for_task(&db, &legacy_task_id, &repo_id).await;
    let legacy_execution_id = new_uuid_v4();
    let (execution_input, subject_input, start_event) = pr8_human_review_start_inputs(
        &legacy_task_id,
        &user_id,
        &legacy_workspace_id,
        &legacy_execution_id,
        &now,
    );
    let legacy_write = ExecutionRepo::create_human_review_execution_with_subject(
        &db,
        execution_input,
        subject_input,
        start_event,
    )
    .await
    .expect_err("a missing TaskRole membership does not infer Human authority");
    assert!(matches!(
        legacy_write,
        DbError::Check(message) if message.contains("current authoritative reviewer membership")
    ));
}

#[tokio::test]
async fn pr8_workspace_free_human_review_start_rechecks_authority_transactionally() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _) = seed_project_repo_agent(&db).await;
    let user_id = seed_user(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "review".to_owned(),
        "Workspace-free transactional Human Review authority",
    )
    .await;
    let (_, membership_id) = seed_pr8_human_reviewer_role(&db, &task_id, &user_id).await;
    RoleMembershipRepo::update(
        &db,
        UpdateRoleMembership {
            id: membership_id,
            expected_version: 1,
            status: RoleMembershipStatus::Suspended,
            updated_at: now_rfc3339(),
            ended_at: None,
        },
    )
    .await
    .expect("Human reviewer membership suspends");

    let rejected_id = new_uuid_v4();
    let (execution, event) = pr8_workspace_free_human_review_start_inputs(
        &task_id,
        &user_id,
        &rejected_id,
        &now_rfc3339(),
    );
    let rejected =
        ExecutionRepo::create_human_review_execution_without_subject(&db, execution, event)
            .await
            .expect_err(
                "replacement TaskRole with inactive membership rejects the workspace-free start",
            );
    assert!(matches!(
        rejected,
        DbError::Check(message) if message.contains("current authoritative reviewer membership")
    ));
    assert!(ExecutionRepo::get_by_id(&db, &rejected_id)
        .await
        .expect("rejected Execution lookup succeeds")
        .is_none());
    let rejected_start_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM domain_event
         WHERE event_type = 'execution.started' AND entity_id = ?",
    )
    .bind(&rejected_id)
    .fetch_one(db.pool())
    .await
    .expect("rejected start event count reads");
    assert_eq!(rejected_start_events, 0);

    let legacy_task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "review".to_owned(),
        "Workspace-free legacy Human Review fallback",
    )
    .await;
    let legacy_execution_id = new_uuid_v4();
    let (execution, event) = pr8_workspace_free_human_review_start_inputs(
        &legacy_task_id,
        &user_id,
        &legacy_execution_id,
        &now_rfc3339(),
    );
    let rejected =
        ExecutionRepo::create_human_review_execution_without_subject(&db, execution, event)
            .await
            .expect_err("a missing TaskRole membership does not infer Human authority");
    assert!(matches!(
        rejected,
        DbError::Check(message) if message.contains("current authoritative reviewer membership")
    ));
}

async fn insert_pr8_review_report(
    db: &SqliteDb,
    execution_id: &str,
    task_id: &str,
    created_at: &str,
    artifact_id: &str,
    content: &str,
) -> std::result::Result<(), sqlx::Error> {
    let digest = hex::encode(sha2::Sha256::digest(content.as_bytes()));
    let mut tx = db.pool().begin().await?;
    sqlx::query(
        "INSERT INTO artifact_execution_producer (artifact_id, execution_id, task_id)
         VALUES (?, ?, ?)",
    )
    .bind(artifact_id)
    .bind(execution_id)
    .bind(task_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO execution_artifact_output
         (execution_id, artifact_id, task_id, kind, digest, created_at)
         VALUES (?, ?, ?, 'review_report', ?, ?)",
    )
    .bind(execution_id)
    .bind(artifact_id)
    .bind(task_id)
    .bind(&digest)
    .bind(created_at)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO artifact
         (id, task_id, kind, storage_kind, content, content_ref, metadata_json, digest, created_at)
         VALUES (?, ?, 'review_report', 'inline', ?, NULL, '{}', ?, ?)",
    )
    .bind(artifact_id)
    .bind(task_id)
    .bind(content)
    .bind(digest)
    .bind(created_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

#[tokio::test]
async fn pr8_legacy_review_backfill_requires_exact_attribution_and_ci_snapshot_is_not_invented() {
    let migration_dir = tempfile::tempdir().expect("migration directory creates");
    let source_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    for entry in std::fs::read_dir(&source_dir).expect("migration source reads") {
        let path = entry.expect("migration entry reads").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("sql") {
            continue;
        }
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("migration filename is UTF-8");
        let version = filename
            .strip_prefix('V')
            .and_then(|version| version.split_once("__"))
            .and_then(|(version, _)| version.parse::<i64>().ok())
            .expect("migration name has a version");
        if version <= 98 {
            std::fs::copy(&path, migration_dir.path().join(filename))
                .expect("pre-PR8 migration copies");
        }
    }

    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    crate::run_migrations_from(&pool, migration_dir.path())
        .await
        .expect("database migrates through V098");
    let db = SqliteDb::new(pool);
    let (project_id, repo_id, _) = seed_project_repo_agent(&db).await;
    let task_id = seed_legacy_task_before_lifecycle(
        &db,
        &project_id,
        &repo_id,
        "review",
        "legacy review migration",
    )
    .await;
    let other_task_id = seed_legacy_task_before_lifecycle(
        &db,
        &project_id,
        &repo_id,
        "review",
        "wrong Task review source",
    )
    .await;
    let user_id = seed_user(&db).await;
    let workspace_id = seed_workspace_for_task(&db, &task_id, &repo_id).await;
    let now = now_rfc3339();
    let base_sha = "aaaaaaa000000000000000000000000000000000";
    let head_sha = "bbbbbbb000000000000000000000000000000000";

    async fn historical_execution(
        db: &SqliteDb,
        id: &str,
        task_id: &str,
        actor: Option<crate::ActorRef>,
        workspace_id: Option<&str>,
        base_sha: Option<&str>,
        head_sha: Option<&str>,
    ) {
        let now = now_rfc3339();
        let (actor_kind, actor_id) = match actor.as_ref() {
            Some(crate::ActorRef::Human(id)) => (Some("human"), Some(id.as_str())),
            Some(crate::ActorRef::Agent(id)) => (Some("agent"), Some(id.as_str())),
            None => (None, None),
        };
        sqlx::query(
            "INSERT INTO execution (
                id, task_id, agent_id, role, purpose, status, actor_kind, actor_id,
                workspace_id, before_sha, after_sha, created_at, updated_at
             ) VALUES (?, ?, NULL, 'reviewer', 'review', 'completed', ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(task_id)
        .bind(actor_kind)
        .bind(actor_id)
        .bind(workspace_id)
        .bind(base_sha)
        .bind(head_sha)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("historical Execution fixture creates");
    }

    async fn historical_review(
        db: &SqliteDb,
        id: &str,
        task_id: &str,
        execution_id: &str,
        attempt: i64,
        summary: &str,
    ) {
        historical_review_state(
            db,
            HistoricalReviewFixture {
                id,
                task_id,
                execution_id,
                attempt,
                summary,
                status: "passed",
                verdict: "pass",
                has_finished_at: true,
            },
        )
        .await;
    }

    struct HistoricalReviewFixture<'a> {
        id: &'a str,
        task_id: &'a str,
        execution_id: &'a str,
        attempt: i64,
        summary: &'a str,
        status: &'a str,
        verdict: &'a str,
        has_finished_at: bool,
    }

    async fn historical_review_state(db: &SqliteDb, fixture: HistoricalReviewFixture<'_>) {
        let HistoricalReviewFixture {
            id,
            task_id,
            execution_id,
            attempt,
            summary,
            status,
            verdict,
            has_finished_at,
        } = fixture;
        let now = now_rfc3339();
        let result = serde_json::json!({
            "schema_version": 1,
            "kind": "review",
            "verdict": verdict,
            "summary": summary,
            "criteria": ["correctness"],
            "findings": [],
            "questions": [],
        });
        sqlx::query(
            "INSERT INTO review
             (id, task_id, execution_id, attempt_number, status, step_results_json,
              started_at, finished_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(task_id)
        .bind(execution_id)
        .bind(attempt)
        .bind(status)
        .bind(serde_json::json!({ "structured_result": result }).to_string())
        .bind(&now)
        .bind(has_finished_at.then_some(now.as_str()))
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("historical Review fixture inserts");
    }

    let attributable_execution_id = new_uuid_v4();
    historical_execution(
        &db,
        &attributable_execution_id,
        &task_id,
        Some(crate::ActorRef::Human(user_id)),
        None,
        Some(base_sha),
        Some(head_sha),
    )
    .await;
    historical_review(
        &db,
        "pr8-historical-attributable",
        &task_id,
        &attributable_execution_id,
        1,
        "Attributable exact report",
    )
    .await;

    let workspace_bound_execution_id = new_uuid_v4();
    historical_execution(
        &db,
        &workspace_bound_execution_id,
        &task_id,
        Some(crate::ActorRef::Human(seed_user(&db).await)),
        Some(&workspace_id),
        Some(base_sha),
        Some(head_sha),
    )
    .await;
    historical_review(
        &db,
        "pr8-historical-subject-unavailable",
        &task_id,
        &workspace_bound_execution_id,
        5,
        "Workspace snapshot was not persisted",
    )
    .await;

    for (review_id, attempt, status, verdict, has_finished_at) in [
        ("pr8-historical-passed-fail", 6, "passed", "fail", true),
        ("pr8-historical-failed-pass", 7, "failed", "pass", true),
        (
            "pr8-historical-passed-needs-human",
            8,
            "passed",
            "needs_human",
            true,
        ),
        (
            "pr8-historical-terminal-no-finish",
            9,
            "passed",
            "pass",
            false,
        ),
    ] {
        let execution_id = new_uuid_v4();
        historical_execution(
            &db,
            &execution_id,
            &task_id,
            Some(crate::ActorRef::Human(seed_user(&db).await)),
            None,
            None,
            None,
        )
        .await;
        historical_review_state(
            &db,
            HistoricalReviewFixture {
                id: review_id,
                task_id: &task_id,
                execution_id: &execution_id,
                attempt,
                summary: "Contradictory terminal history",
                status,
                verdict,
                has_finished_at,
            },
        )
        .await;
    }

    let ambiguous_execution_id = new_uuid_v4();
    historical_execution(
        &db,
        &ambiguous_execution_id,
        &task_id,
        Some(crate::ActorRef::Human(seed_user(&db).await)),
        None,
        None,
        None,
    )
    .await;
    historical_review(
        &db,
        "pr8-historical-ambiguous-a",
        &task_id,
        &ambiguous_execution_id,
        2,
        "Conflicting output A",
    )
    .await;
    historical_review(
        &db,
        "pr8-historical-ambiguous-b",
        &task_id,
        &ambiguous_execution_id,
        3,
        "Conflicting output B",
    )
    .await;

    let wrong_task_execution_id = new_uuid_v4();
    historical_execution(
        &db,
        &wrong_task_execution_id,
        &task_id,
        Some(crate::ActorRef::Human(seed_user(&db).await)),
        None,
        None,
        None,
    )
    .await;
    historical_review(
        &db,
        "pr8-historical-wrong-task",
        &other_task_id,
        &wrong_task_execution_id,
        1,
        "Wrong Task source",
    )
    .await;

    let missing_actor_execution_id = new_uuid_v4();
    historical_execution(
        &db,
        &missing_actor_execution_id,
        &task_id,
        None,
        None,
        None,
        None,
    )
    .await;
    historical_review(
        &db,
        "pr8-historical-missing-actor",
        &task_id,
        &missing_actor_execution_id,
        4,
        "No persisted Actor",
    )
    .await;

    let ci_results = serde_json::json!([{
        "command": "test -d .",
        "exit_code": 0,
        "started_at": now,
        "finished_at": now,
        "output_tail": "PASS",
    }]);
    sqlx::query(
        "INSERT INTO review_evidence_bundle
         (id, review_id, task_id, reviewer_execution_id, plan_revision_id, plan_digest,
          base_sha, head_sha, diff_text, diff_digest, ci_results_json, fresh_session, created_at)
         VALUES (?, ?, ?, ?, NULL, NULL, ?, ?, 'exact diff', 'diff-hash', ?, 1, ?)",
    )
    .bind(new_uuid_v4())
    .bind("pr8-historical-subject-unavailable")
    .bind(&task_id)
    .bind(&workspace_bound_execution_id)
    .bind(base_sha)
    .bind(head_sha)
    .bind(ci_results.to_string())
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("V084 CI history inserts");

    std::fs::copy(
        source_dir.join("V099__review_executions_validation_runs_evidence.sql"),
        migration_dir
            .path()
            .join("V099__review_executions_validation_runs_evidence.sql"),
    )
    .expect("V099 migration copies");
    crate::run_migrations_from(db.pool(), migration_dir.path())
        .await
        .expect("PR8 migration maps only fully attributable Reviews");

    let migrated: (String, String) = sqlx::query_as(
        "SELECT migration_status, artifact_id FROM legacy_review_artifact_migration
         WHERE review_id = 'pr8-historical-attributable'",
    )
    .fetch_one(db.pool())
    .await
    .expect("attributable Review audit reads");
    assert_eq!(migrated.0, "migrated");
    let report = crate::CollaborationRepo::get_artifact(&db, &migrated.1)
        .await
        .expect("historical Artifact lookup succeeds")
        .expect("attributable ReviewReport persists");
    assert!(matches!(
        report.producer,
        crate::ArtifactProducer::Execution { execution_id, actor: crate::ActorRef::Human(_) }
            if execution_id == attributable_execution_id
    ));
    let report_content: serde_json::Value =
        serde_json::from_str(report.content.as_deref().expect("inline report content"))
            .expect("historical ReviewReport content parses");
    assert_eq!(report_content["subject"]["task_id"], task_id);
    assert_eq!(
        report_content["subject"]["review_execution_id"],
        attributable_execution_id
    );
    assert_eq!(report_content["subject"]["head_commit_sha"], head_sha);
    assert!(report_content["subject"]["workspace_snapshot_digest"].is_null());

    let statuses = sqlx::query_as::<_, (String, String)>(
        "SELECT review_id, migration_status FROM legacy_review_artifact_migration
         WHERE review_id LIKE 'pr8-historical-%' ORDER BY review_id",
    )
    .fetch_all(db.pool())
    .await
    .expect("legacy Review audit statuses read");
    assert!(statuses.contains(&(
        "pr8-historical-ambiguous-a".to_owned(),
        "ambiguous".to_owned()
    )));
    assert!(statuses.contains(&(
        "pr8-historical-ambiguous-b".to_owned(),
        "ambiguous".to_owned()
    )));
    assert!(statuses.contains(&(
        "pr8-historical-wrong-task".to_owned(),
        "wrong_task".to_owned()
    )));
    assert!(statuses.contains(&(
        "pr8-historical-missing-actor".to_owned(),
        "actor_missing".to_owned()
    )));
    assert!(statuses.contains(&(
        "pr8-historical-subject-unavailable".to_owned(),
        "subject_unavailable".to_owned()
    )));
    for review_id in [
        "pr8-historical-passed-fail",
        "pr8-historical-failed-pass",
        "pr8-historical-passed-needs-human",
    ] {
        assert!(statuses.contains(&(review_id.to_owned(), "status_verdict_mismatch".to_owned())));
    }
    assert!(statuses.contains(&(
        "pr8-historical-terminal-no-finish".to_owned(),
        "terminal_timestamp_missing".to_owned()
    )));
    let rejected_artifacts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM legacy_review_artifact_migration
         WHERE review_id IN (
             'pr8-historical-passed-fail', 'pr8-historical-failed-pass',
             'pr8-historical-passed-needs-human', 'pr8-historical-terminal-no-finish',
             'pr8-historical-subject-unavailable'
         ) AND artifact_id IS NOT NULL",
    )
    .fetch_one(db.pool())
    .await
    .expect("contradictory and incomplete history has no Artifact");
    assert_eq!(rejected_artifacts, 0);
    let ci_status: String = sqlx::query_scalar(
        "SELECT migration_status FROM legacy_ci_validation_migration
         WHERE review_id = 'pr8-historical-subject-unavailable' AND step_index = 0",
    )
    .fetch_one(db.pool())
    .await
    .expect("legacy CI audit status reads");
    assert_eq!(ci_status, "insufficient_provenance");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM validation_run")
            .fetch_one(db.pool())
            .await
            .expect("no fabricated ValidationRuns"),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM review")
            .fetch_one(db.pool())
            .await
            .expect("historical Review rows remain"),
        10
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM review_evidence_bundle")
            .fetch_one(db.pool())
            .await
            .expect("V084 evidence bundle remains"),
        1
    );
}

#[tokio::test]
async fn migration_creates_schema_and_enforces_foreign_keys() {
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations(&pool).await.expect("migrations run");

    let now = now_rfc3339();
    let project_id = new_uuid_v4();
    let repo_id = new_uuid_v4();
    let agent_id = new_uuid_v4();
    let task_id = new_uuid_v4();
    let execution_id = new_uuid_v4();
    let db = SqliteDb::new(pool.clone());
    let daemon_id = seed_daemon(&db).await;

    assert!(validate_uuid_v4(&project_id));

    sqlx::query(
        "INSERT INTO project (id, name, settings, created_at, updated_at) VALUES (?, ?, '{}', ?, ?)",
    )
    .bind(&project_id)
    .bind("Forge")
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("project inserts");

    sqlx::query("INSERT INTO repo (id, project_id, name, remote_url, local_path, work_mode, default_branch, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")
    .bind(&repo_id)
    .bind(&project_id)
    .bind("forge")
    .bind("https://example.com/forge.git")
    .bind("/tmp/forge-test-repo")
    .bind("direct_merge")
    .bind("main")
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("repo inserts");

    AgentRepo::create(
        &db,
        CreateAgent {
            id: agent_id.clone(),
            name: "shell".to_owned(),
            description: None,
            executor_type: "shell".to_owned(),
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: "[]".to_owned(),
            config_json: "{}".to_owned(),
            credential_ref: None,
            daemon_id: Some(daemon_id),
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Idle,
            last_heartbeat_at: None,
            is_default: false,
            paused: false,
            owner_id: None,
            visibility: "global".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("agent inserts");

    TaskRepo::create(
        &db,
        CreateTask {
            id: task_id.clone(),
            project_id: project_id.clone(),
            repo_id: Some(repo_id.clone()),
            repositories: Vec::new(),
            parent_task_id: None,
            title: "Build DB foundation".to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("canonical task and lifecycle create");
    assert_eq!(
        TaskLifecycleRepo::get_task_lifecycle(&db, &task_id)
            .await
            .expect("TaskLifecycle lookup succeeds")
            .expect("canonical Task has TaskLifecycle")
            .state,
        crate::TaskLifecycleState::Ready
    );

    let rejected_task_id = "00000000-0000-4000-8000-000000000099".to_owned();
    sqlx::query(
        "CREATE TRIGGER reject_task_lifecycle_for_test
         BEFORE INSERT ON task_lifecycle
         WHEN NEW.task_id = '00000000-0000-4000-8000-000000000099'
         BEGIN SELECT RAISE(ABORT, 'injected lifecycle insert failure'); END",
    )
    .execute(&pool)
    .await
    .expect("failure injection trigger creates");
    let rejected = TaskRepo::create(
        &db,
        CreateTask {
            id: rejected_task_id.clone(),
            project_id: project_id.clone(),
            repo_id: Some(repo_id.clone()),
            repositories: Vec::new(),
            parent_task_id: None,
            title: "Must roll back without lifecycle".to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await;
    assert!(
        rejected.is_err(),
        "injected lifecycle write must abort creation"
    );
    assert!(TaskRepo::get_by_id(&db, &rejected_task_id, true)
        .await
        .expect("rejected Task lookup succeeds")
        .is_none());
    assert!(
        TaskLifecycleRepo::get_task_lifecycle(&db, &rejected_task_id)
            .await
            .expect("rejected lifecycle lookup succeeds")
            .is_none()
    );

    sqlx::query(
        "INSERT INTO execution (id, task_id, agent_id, role, status, logs_path, created_at, updated_at) VALUES (?, ?, ?, 'executor', 'running', ?, ?, ?)",
    )
    .bind(&execution_id)
    .bind(&task_id)
    .bind(&agent_id)
    .bind(format!("sessions/{task_id}/processes/{execution_id}.jsonl"))
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("execution inserts");

    let bad_execution_result = sqlx::query(
        "INSERT INTO execution (id, task_id, created_at, updated_at) VALUES (?, ?, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(new_uuid_v4())
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await;
    assert!(bad_execution_result.is_err());
    let legacy_review_table_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'review'",
    )
    .fetch_one(&pool)
    .await
    .expect("legacy Review schema lookup");
    assert_eq!(legacy_review_table_count, 0);
}

#[tokio::test]
async fn delete_lifecycle_foreign_keys_match_repository_operations() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Delete lifecycle",
    )
    .await;
    let now = now_rfc3339();
    let workspace_id = new_uuid_v4();

    WorkspaceRepo::create(
        &db,
        CreateWorkspace {
            id: workspace_id.clone(),
            task_id: task_id.clone(),
            repo_id: repo_id.clone(),
            worktree_path: "/tmp/forge-delete-lifecycle".to_owned(),
            branch: workspace::task_branch_name(&task_id),
            status: WorkspaceStatus::Ready,
            before_sha: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("workspace creates");

    let execution = ExecutionRepo::create(
        &db,
        CreateExecution {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: None,
            harness_session_id: None,
            role: "executor".to_owned(),
            status: ExecutionStatus::Running,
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
            error: None,
            executor_config_snapshot_json: None,
            workspace_id: Some(workspace_id.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("execution creates");

    WorkspaceRepo::delete(&db, &workspace_id)
        .await
        .expect("workspace delete clears execution link");
    let execution = ExecutionRepo::get_by_id(&db, &execution.id)
        .await
        .expect("execution loads")
        .expect("execution remains");
    assert_eq!(execution.workspace_id, None);

    ProjectRepo::delete(&db, &project_id, None)
        .await
        .expect("project delete cascades through task data");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM task WHERE project_id = ?")
            .bind(&project_id)
            .fetch_one(db.pool())
            .await
            .expect("task count"),
        0
    );
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Repo cascade",
    )
    .await;
    assert!(matches!(
        RepoRepo::delete(&db, &repo_id).await,
        Err(DbError::RepoInUse)
    ));
    assert!(RepoRepo::get_by_id(&db, &repo_id)
        .await
        .expect("Repo lookup succeeds")
        .is_some());
    let selected_repo: Option<String> =
        sqlx::query_scalar("SELECT primary_repo_id FROM project WHERE id = ?")
            .bind(&project_id)
            .fetch_one(db.pool())
            .await
            .expect("primary Repo remains selected");
    assert_eq!(selected_repo.as_deref(), Some(repo_id.as_str()));
    assert!(TaskRepo::get_by_id(&db, &task_id, false)
        .await
        .expect("task lookup succeeds")
        .is_some());
}

#[tokio::test]
async fn sqlite_repo_create_round_trips_local_path() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let project_id = new_uuid_v4();
    let repo_id = new_uuid_v4();

    ProjectRepo::create(
        &db,
        CreateProject {
            id: project_id.clone(),
            name: "Forge".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("project creates");

    let repo = RepoRepo::create(
        &db,
        CreateRepo {
            id: repo_id,
            project_id,
            name: "forge".to_owned(),
            remote_url: "https://example.com/forge.git".to_owned(),
            local_path: Some("/tmp/forge-test-repo".to_owned()),
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("local repo creates");

    assert_eq!(repo.work_mode, WorkMode::DirectMerge);
    assert_eq!(repo.local_path, Some("/tmp/forge-test-repo".to_owned()));
    assert_eq!(repo.remote_url, "https://example.com/forge.git");
}

#[tokio::test]
async fn sqlite_repo_create_round_trips_remote_url() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let project_id = new_uuid_v4();
    let repo_id = new_uuid_v4();

    ProjectRepo::create(
        &db,
        CreateProject {
            id: project_id.clone(),
            name: "Forge".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("project creates");

    let repo = RepoRepo::create(
        &db,
        CreateRepo {
            id: repo_id,
            project_id,
            name: "forge".to_owned(),
            remote_url: "https://example.com/forge.git".to_owned(),
            local_path: None,
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("remote repo creates");

    assert_eq!(repo.work_mode, WorkMode::DirectMerge);
    assert_eq!(repo.local_path, None);
    assert_eq!(repo.remote_url, "https://example.com/forge.git");
}

#[tokio::test]
async fn sqlite_repo_create_rejects_missing_remote_url() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let project_id = new_uuid_v4();

    ProjectRepo::create(
        &db,
        CreateProject {
            id: project_id.clone(),
            name: "Forge".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("project creates");

    let result = sqlx::query("INSERT INTO repo (id, project_id, name, remote_url, local_path, work_mode, default_branch, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(new_uuid_v4())
        .bind(project_id)
        .bind("forge")
        .bind(None::<String>)
        .bind(None::<String>)
        .bind(WorkMode::DirectMerge.to_string())
        .bind("main")
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .map_err(crate::DbError::from);

    assert!(matches!(result, Err(DbError::Sqlx(_))));
}

#[tokio::test]
async fn execution_read_write_updates_wait_for_a_concurrent_sqlite_writer() {
    let directory = tempfile::tempdir().expect("database directory");
    let url = format!(
        "sqlite://{}",
        directory.path().join("dispatch.sqlite").display()
    );
    let pool = create_sqlite_pool(&url).await.expect("pool");
    run_migrations(&pool).await.expect("migrations");
    let db = std::sync::Arc::new(SqliteDb::new(pool));
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "review".to_owned(),
        "Dispatch contention",
    )
    .await;
    let now = now_rfc3339();
    let execution_id = new_uuid_v4();
    ExecutionRepo::create(
        &*db,
        CreateExecution {
            id: execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id),
            actor_ref: None,
            harness_session_id: None,
            role: "auditor".to_owned(),
            status: ExecutionStatus::Running,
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
            error: None,
            executor_config_snapshot_json: None,
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("execution");
    for with_event in [false, true] {
        let mut writer = db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .expect("writer lock");
        sqlx::query("UPDATE task SET updated_at = updated_at WHERE id = ?")
            .bind(&task_id)
            .execute(&mut *writer)
            .await
            .expect("concurrent durable write");
        let pending_db = std::sync::Arc::clone(&db);
        let input = UpdateExecution {
            id: execution_id.clone(),
            status: None,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: None,
            logs_path: Some(Some("dispatch.jsonl".to_owned())),
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        };
        let event = CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.activity_recorded".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: execution_id.clone(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: task_id.clone(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now.clone(),
        };
        let mut pending = tokio::spawn(async move {
            if with_event {
                ExecutionRepo::update_with_event(&*pending_db, input, event)
                    .await
                    .map(|(execution, _)| execution)
            } else {
                ExecutionRepo::update(&*pending_db, input).await
            }
        });
        let early = tokio::time::timeout(std::time::Duration::from_millis(200), &mut pending).await;
        assert!(early.is_err(), "a write must wait for the writer instead of failing a deferred read-to-write upgrade: {early:?}");
        writer.commit().await.expect("release writer");
        let result = pending
            .await
            .expect("update task")
            .expect("update succeeds after lock release");
        assert_eq!(result.logs_path.as_deref(), Some("dispatch.jsonl"));
    }
}

#[tokio::test]
async fn sqlite_execution_role_auditor_round_trips() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "review".to_string(),
        "Audit me",
    )
    .await;
    let execution_id = new_uuid_v4();

    let created = ExecutionRepo::create(
        &db,
        CreateExecution {
            id: execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id),
            actor_ref: None,
            harness_session_id: None,
            role: "auditor".to_string(),
            status: ExecutionStatus::Running,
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
            error: None,
            executor_config_snapshot_json: None,
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("auditor execution creates");

    assert_eq!(created.role, "auditor".to_string());

    let loaded = ExecutionRepo::get_by_id(&db, &execution_id)
        .await
        .expect("auditor execution loads")
        .expect("auditor execution exists");
    assert_eq!(loaded.role, "auditor".to_string());
    assert_eq!(
        ExecutionRepo::list_by_task(&db, &task_id, page(10))
            .await
            .expect("executions list")
            .items
            .first()
            .map(|execution| &execution.role),
        Some(&"auditor".to_string())
    );
}

#[tokio::test]
async fn running_execution_admission_is_fenced_after_terminal_task_lifecycle() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "cancelled".to_owned(),
        "Terminal Task",
    )
    .await;

    let create_execution = |id: String, status: ExecutionStatus| CreateExecution {
        id,
        task_id: task_id.clone(),
        agent_id: Some(agent_id.clone()),
        actor_ref: None,
        harness_session_id: None,
        role: "executor".to_owned(),
        status,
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
        error: None,
        executor_config_snapshot_json: None,
        workspace_id: None,
        created_at: now.clone(),
        updated_at: now.clone(),
    };

    assert!(ExecutionRepo::create(
        &db,
        create_execution(new_uuid_v4(), ExecutionStatus::Running),
    )
    .await
    .is_err());

    let completed = ExecutionRepo::create(
        &db,
        create_execution(new_uuid_v4(), ExecutionStatus::Completed),
    )
    .await
    .expect("terminal historical Execution remains recordable");
    assert!(ExecutionRepo::update(
        &db,
        UpdateExecution {
            id: completed.id,
            status: Some(ExecutionStatus::Running),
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
            updated_at: now,
        },
    )
    .await
    .is_err());
}

#[tokio::test]
async fn migration_runner_is_idempotent() {
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");

    run_migrations(&pool).await.expect("first run succeeds");
    run_migrations(&pool).await.expect("second run succeeds");

    let applied_count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM _migration")
        .fetch_one(&pool)
        .await
        .expect("migration count loads");
    let expected_count = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations"))
        .expect("migration directory reads")
        .filter(|entry| {
            entry
                .as_ref()
                .ok()
                .and_then(|entry| entry.path().file_name()?.to_str().map(str::to_owned))
                .is_some_and(|filename| filename.starts_with('V') && filename.ends_with(".sql"))
        })
        .count() as i64;
    assert_eq!(applied_count, expected_count);
}

#[tokio::test]
async fn multirepo_workspace_v182_allows_multiple_scopes_and_active_repo_leases() {
    let db = sqlite_db().await;
    let fixture = seed_multirepo_fixture(&db, false).await;
    let work_unit_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "implementer",
        true,
        Some(&fixture.agent_id),
    )
    .await;
    let now = now_rfc3339();
    let group = WorkspaceRepo::create_group_for_work_unit(
        &db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.clone(),
            root_path: format!("/tmp/forge-m2-groups/{work_unit_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("WorkUnit workspace group creates");
    let primary_workspace_id = create_test_work_unit_workspace(
        &db,
        &fixture.task_id,
        &work_unit_id,
        &group.id,
        &fixture.primary_repo_id,
        "primary-base",
    )
    .await;
    let affected_workspace_id = create_test_work_unit_workspace(
        &db,
        &fixture.task_id,
        &work_unit_id,
        &group.id,
        &fixture.affected_repo_id,
        "affected-base",
    )
    .await;
    let workspaces = WorkUnitWorkspaceRepo::list_by_work_unit_id(&db, &work_unit_id)
        .await
        .expect("all WorkUnit Workspaces list");
    assert_eq!(workspaces.len(), 2);

    let task = TaskRepo::get_by_id(&db, &fixture.task_id, true)
        .await
        .expect("Task lookup")
        .expect("Task exists");
    let execution_id = new_uuid_v4();
    let execution = CreateExecution {
        id: execution_id.clone(),
        task_id: fixture.task_id.clone(),
        agent_id: Some(fixture.agent_id.clone()),
        actor_ref: Some(crate::ActorRef::Agent(fixture.agent_id.clone())),
        role: "implementer".to_owned(),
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
        before_sha: Some("primary-base".to_owned()),
        after_sha: None,
        error: None,
        executor_config_snapshot_json: Some(
            authorized_agent_execution_snapshot(&db, &fixture.agent_id).await,
        ),
        workspace_id: Some(primary_workspace_id.clone()),
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    let lease_for = |workspace_id: &str, repo_id: &str, base_ref: &str, operation_suffix: &str| {
        CreateWorkspaceLease {
            id: new_uuid_v4(),
            project_id: fixture.project_id.clone(),
            task_id: fixture.task_id.clone(),
            work_unit_id: Some(work_unit_id.clone()),
            workspace_id: Some(workspace_id.to_owned()),
            task_version: task.version,
            execution_id: execution_id.clone(),
            operation_idempotency_key: format!("{execution_id}:{operation_suffix}"),
            repository_binding_id: repo_id.to_owned(),
            base_ref: base_ref.to_owned(),
            role: "worker".to_owned(),
            capabilities_json: r#"["repository_write"]"#.to_owned(),
            assigned_principal_type: "agent".to_owned(),
            assigned_principal_id: fixture.agent_id.clone(),
            capability_profile_revision: "forge.capability-profile/v1".to_owned(),
            capability_profile_digest:
                "sha256:eeb061a14ab862e1a7b16989ef637293ba538f46122ff28b30313d330dbae4a8".to_owned(),
            issuing_principal_type: "system".to_owned(),
            issuing_principal_id: "task-service-scheduler".to_owned(),
            issued_at: now.clone(),
            expires_at: "9999-01-01T00:00:00Z".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        }
    };
    let event = CreateDomainEvent {
        id: new_uuid_v4(),
        event_type: "execution.started".to_owned(),
        entity_type: "execution".to_owned(),
        entity_id: execution_id.clone(),
        actor_type: "agent".to_owned(),
        actor_id: Some(fixture.agent_id.clone()),
        scope_type: "task".to_owned(),
        scope_id: fixture.task_id.clone(),
        correlation_id: execution_id.clone(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some(format!("execution.started:{execution_id}")),
        payload_json: serde_json::json!({
            "execution_id": execution_id,
            "task_id": fixture.task_id,
            "work_unit_id": work_unit_id,
            "agent_id": fixture.agent_id,
            "status": "running",
        })
        .to_string(),
        created_at: now.clone(),
    };
    WorkUnitExecutionRepo::create_for_work_unit(
        &db,
        CreateWorkUnitExecution {
            execution,
            work_unit_id: work_unit_id.clone(),
            work_unit_version: 1,
            workspace_leases: vec![
                lease_for(
                    &primary_workspace_id,
                    &fixture.primary_repo_id,
                    "primary-base",
                    "primary",
                ),
                lease_for(
                    &affected_workspace_id,
                    &fixture.affected_repo_id,
                    "affected-base",
                    "affected",
                ),
            ],
        },
        event,
    )
    .await
    .expect("one Execution admits leases for both writable repositories");

    let active_leases = WorkspaceLeaseRepo::list_active_for_work_unit(&db, &work_unit_id)
        .await
        .expect("active WorkUnit leases list");
    assert_eq!(active_leases.len(), 2);
    assert!(active_leases
        .iter()
        .any(|lease| lease.workspace_id.as_deref() == Some(primary_workspace_id.as_str())));
    assert!(active_leases
        .iter()
        .any(|lease| lease.workspace_id.as_deref() == Some(affected_workspace_id.as_str())));
}

#[tokio::test]
async fn multirepo_workspace_context_snapshot_pins_once_and_is_immutable() {
    let db = sqlite_db().await;
    let fixture = seed_multirepo_fixture(&db, true).await;
    let context_repo_id = fixture
        .context_repo_id
        .as_deref()
        .expect("fixture has a context repository");
    let first = TaskRepo::pin_context_repository_snapshot(
        &db,
        CreateTaskRepositoryContextSnapshot {
            task_id: fixture.task_id.clone(),
            repo_id: context_repo_id.to_owned(),
            commit_sha: "context-first-pin".to_owned(),
            captured_at: "2026-11-20T10:00:00Z".to_owned(),
        },
    )
    .await
    .expect("first context snapshot pins");
    let replay = TaskRepo::pin_context_repository_snapshot(
        &db,
        CreateTaskRepositoryContextSnapshot {
            task_id: fixture.task_id.clone(),
            repo_id: context_repo_id.to_owned(),
            commit_sha: "context-later-head".to_owned(),
            captured_at: "2026-11-20T11:00:00Z".to_owned(),
        },
    )
    .await
    .expect("context pin replay returns the first snapshot");
    assert_eq!(replay, first);

    let update = sqlx::query(
        "UPDATE task_repository_context_snapshot
         SET commit_sha = 'invented-replacement'
         WHERE task_id = ? AND repo_id = ?",
    )
    .bind(&fixture.task_id)
    .bind(context_repo_id)
    .execute(db.pool())
    .await
    .expect_err("context snapshot cannot be updated");
    assert!(update
        .to_string()
        .contains("context repository snapshot is immutable"));
}

#[tokio::test]
async fn multirepo_result_rows_require_exact_task_repo_and_workspace() {
    let db = sqlite_db().await;
    let fixture = seed_multirepo_fixture(&db, false).await;
    let now = now_rfc3339();
    let workspace = WorkspaceRepo::create(
        &db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.primary_repo_id.clone(),
            worktree_path: format!("/tmp/forge-m2-integration/{}", fixture.task_id),
            branch: "agent/m2-result".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("primary-base".to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("primary integration Workspace creates");
    let execution_id =
        insert_legacy_completed_execution(&db, &fixture.task_id, Some(&workspace.id)).await;
    let valid = crate::ExecutionRepositoryResult {
        execution_id: execution_id.clone(),
        task_id: fixture.task_id.clone(),
        repo_id: fixture.primary_repo_id.clone(),
        workspace_id: workspace.id.clone(),
        before_sha: Some("primary-base".to_owned()),
        after_sha: Some("primary-head".to_owned()),
        snapshot_digest: None,
        created_at: now.clone(),
    };
    let recorded = ExecutionRepo::record_repository_results(&db, &execution_id, &[valid])
        .await
        .expect("the exact Task repository and Workspace result records");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].repo_id, fixture.primary_repo_id);

    let wrong_repo_execution =
        insert_legacy_completed_execution(&db, &fixture.task_id, Some(&workspace.id)).await;
    let wrong_repo = crate::ExecutionRepositoryResult {
        execution_id: wrong_repo_execution.clone(),
        task_id: fixture.task_id.clone(),
        repo_id: fixture.affected_repo_id.clone(),
        workspace_id: workspace.id.clone(),
        before_sha: Some("primary-base".to_owned()),
        after_sha: Some("affected-head".to_owned()),
        snapshot_digest: None,
        created_at: now.clone(),
    };
    assert!(
        ExecutionRepo::record_repository_results(&db, &wrong_repo_execution, &[wrong_repo])
            .await
            .is_err()
    );

    let other_task_id = seed_task(
        &db,
        &fixture.project_id,
        &fixture.primary_repo_id,
        None,
        "todo".to_owned(),
        "Other result task",
    )
    .await;
    let cross_task = crate::ExecutionRepositoryResult {
        execution_id,
        task_id: other_task_id,
        repo_id: fixture.primary_repo_id,
        workspace_id: workspace.id,
        before_sha: Some("primary-base".to_owned()),
        after_sha: Some("wrong-task-head".to_owned()),
        snapshot_digest: None,
        created_at: now,
    };
    let cross_task_execution_id = recorded[0].execution_id.clone();
    assert!(
        ExecutionRepo::record_repository_results(&db, &cross_task_execution_id, &[cross_task])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn multirepo_result_review_and_requirement_rows_bind_exact_execution() {
    let db = sqlite_db().await;
    let fixture = seed_multirepo_fixture(&db, false).await;
    let source_work_unit_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "implementer",
        true,
        Some(&fixture.agent_id),
    )
    .await;
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO work_unit_repository (work_unit_id, task_id, repo_id, created_at)
         VALUES (?, ?, ?, ?)",
    )
    .bind(&source_work_unit_id)
    .bind(&fixture.task_id)
    .bind(&fixture.affected_repo_id)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("source WorkUnit selects the non-primary affected repository");
    let group = WorkspaceRepo::create_group_for_work_unit(
        &db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: source_work_unit_id.clone(),
            root_path: format!("/tmp/forge-m2-results/{source_work_unit_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("selected WorkUnit group creates");
    let affected_workspace_id = create_test_work_unit_workspace(
        &db,
        &fixture.task_id,
        &source_work_unit_id,
        &group.id,
        &fixture.affected_repo_id,
        "affected-base",
    )
    .await;

    let execution_id = insert_legacy_completed_execution(&db, &fixture.task_id, None).await;
    sqlx::query("UPDATE execution SET work_unit_id = ?, work_unit_version = 1 WHERE id = ?")
        .bind(&source_work_unit_id)
        .bind(&execution_id)
        .execute(db.pool())
        .await
        .expect("fixture Execution binds to the selected WorkUnit result");
    let execution_result = crate::ExecutionRepositoryResult {
        execution_id: execution_id.clone(),
        task_id: fixture.task_id.clone(),
        repo_id: fixture.affected_repo_id.clone(),
        workspace_id: affected_workspace_id.clone(),
        before_sha: Some("affected-base".to_owned()),
        after_sha: Some("affected-head".to_owned()),
        snapshot_digest: None,
        created_at: now.clone(),
    };
    ExecutionRepo::record_repository_results(&db, &execution_id, &[execution_result])
        .await
        .expect("selected repository result records");
    sqlx::query(
        "UPDATE work_unit SET status = 'completed', version = version + 1, updated_at = ?
         WHERE id = ? AND version = 1",
    )
    .bind(&now)
    .bind(&source_work_unit_id)
    .execute(db.pool())
    .await
    .expect("WorkUnit completion accepts the exact non-primary repository result");

    let valid_review_work_unit_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "reviewer",
        false,
        None,
    )
    .await;
    let reviewer_role = TaskRoleRepo::get_by_task_and_role(&db, &fixture.task_id, "reviewer")
        .await
        .expect("reviewer TaskRole lookup succeeds")
        .expect("reviewer TaskRole exists");
    sqlx::query(
        "UPDATE task_role_capability_configuration
         SET configuration_json = ? WHERE task_role_id = ?",
    )
    .bind(r#"{"schema_version":1,"display_label":null,"capabilities":["formal_review"],"rework":null}"#)
    .bind(&reviewer_role.id)
    .execute(db.pool())
    .await
    .expect("reviewer fixture receives its formal_review capability");
    insert_test_review_subject_scalar(
        &db,
        &valid_review_work_unit_id,
        &fixture.task_id,
        &source_work_unit_id,
        &execution_id,
    )
    .await
    .expect("review subject scalar binds exact completed source Execution");
    let valid_review_repository = crate::WorkUnitReviewSubjectRepository {
        review_work_unit_id: valid_review_work_unit_id,
        task_id: fixture.task_id.clone(),
        repo_id: fixture.affected_repo_id.clone(),
        reviewed_work_unit_id: source_work_unit_id.clone(),
        reviewed_work_unit_version: Some(1),
        result_execution_id: Some(execution_id.clone()),
        result_artifact_id: None,
        result_commit_sha: Some("affected-head".to_owned()),
        result_workspace_id: Some(affected_workspace_id.clone()),
        workspace_snapshot_digest: None,
        created_at: now.clone(),
    };
    insert_review_subject_repository(&db, &valid_review_repository)
        .await
        .expect("per-repository review subject binds the exact Execution result");

    let wrong_version_review_work_unit_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "reviewer",
        false,
        None,
    )
    .await;
    insert_test_review_subject_scalar(
        &db,
        &wrong_version_review_work_unit_id,
        &fixture.task_id,
        &source_work_unit_id,
        &execution_id,
    )
    .await
    .expect("second review subject scalar inserts");
    let wrong_version = crate::WorkUnitReviewSubjectRepository {
        review_work_unit_id: wrong_version_review_work_unit_id,
        reviewed_work_unit_version: Some(2),
        ..valid_review_repository.clone()
    };
    assert!(insert_review_subject_repository(&db, &wrong_version)
        .await
        .is_err());

    let orphan_review_work_unit_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "reviewer",
        false,
        None,
    )
    .await;
    let orphan_review = crate::WorkUnitReviewSubjectRepository {
        review_work_unit_id: orphan_review_work_unit_id,
        ..valid_review_repository.clone()
    };
    assert!(insert_review_subject_repository(&db, &orphan_review)
        .await
        .is_err());

    let digest_review_work_unit_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "reviewer",
        false,
        None,
    )
    .await;
    insert_test_review_subject_scalar(
        &db,
        &digest_review_work_unit_id,
        &fixture.task_id,
        &source_work_unit_id,
        &execution_id,
    )
    .await
    .expect("digest review subject scalar inserts");
    let digest_mismatch = crate::WorkUnitReviewSubjectRepository {
        review_work_unit_id: digest_review_work_unit_id,
        workspace_snapshot_digest: Some("a".repeat(64)),
        ..valid_review_repository.clone()
    };
    assert!(insert_review_subject_repository(&db, &digest_mismatch)
        .await
        .is_err());

    let valid_correction_work_unit_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "implementer",
        false,
        None,
    )
    .await;
    insert_test_result_requirement_scalar(
        &db,
        &valid_correction_work_unit_id,
        &fixture.task_id,
        &source_work_unit_id,
        &execution_id,
    )
    .await
    .expect("result requirement scalar inserts");
    let valid_requirement_repository = crate::WorkUnitResultRequirementRepository {
        work_unit_id: valid_correction_work_unit_id,
        task_id: fixture.task_id.clone(),
        repo_id: fixture.affected_repo_id.clone(),
        source_work_unit_id: source_work_unit_id.clone(),
        source_work_unit_version: 1,
        result_execution_id: execution_id.clone(),
        result_artifact_id: None,
        result_commit_sha: Some("affected-head".to_owned()),
        result_workspace_id: Some(affected_workspace_id.clone()),
        workspace_snapshot_digest: None,
        created_at: now.clone(),
    };
    insert_result_requirement_repository(&db, &valid_requirement_repository)
        .await
        .expect("result requirement binds its exact repository result");

    let wrong_version_correction_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "implementer",
        false,
        None,
    )
    .await;
    insert_test_result_requirement_scalar(
        &db,
        &wrong_version_correction_id,
        &fixture.task_id,
        &source_work_unit_id,
        &execution_id,
    )
    .await
    .expect("second result requirement scalar inserts");
    let wrong_requirement_version = crate::WorkUnitResultRequirementRepository {
        work_unit_id: wrong_version_correction_id,
        source_work_unit_version: 2,
        ..valid_requirement_repository.clone()
    };
    assert!(
        insert_result_requirement_repository(&db, &wrong_requirement_version)
            .await
            .is_err()
    );

    let orphan_correction_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "implementer",
        false,
        None,
    )
    .await;
    let orphan_requirement = crate::WorkUnitResultRequirementRepository {
        work_unit_id: orphan_correction_id,
        ..valid_requirement_repository
    };
    assert!(
        insert_result_requirement_repository(&db, &orphan_requirement)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn v148_facts_and_legacy_task_roles_survive_role_capability_migrations() {
    let migrations = tempfile::TempDir::new().expect("migration temp dir");
    copy_migrations_through(148, migrations.path());
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations_from(&pool, migrations.path())
        .await
        .expect("database migrates through the V148 baseline");

    let now = now_rfc3339();
    let user_id = new_uuid_v4();
    let project_id = new_uuid_v4();
    let task_id = new_uuid_v4();
    let work_unit_id = new_uuid_v4();
    let gate_id = new_uuid_v4();
    let evaluation_id = new_uuid_v4();
    let digest_a = "a".repeat(64);
    let digest_b = "b".repeat(64);
    let digest_c = "c".repeat(64);

    sqlx::query(
        "INSERT INTO user (id, email, password_hash, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&user_id)
    .bind(format!("{user_id}@example.invalid"))
    .bind("fixture-only-password-hash")
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("fixture Human exists");
    sqlx::query(
        "INSERT INTO project (
            id, name, settings, primary_repo_id, owner_id, project_hooks_json,
            project_work_epoch, created_at, updated_at
         ) VALUES (?, ?, '{}', NULL, NULL, '[]', 0, ?, ?)",
    )
    .bind(&project_id)
    .bind("V148 migration fixture")
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("fixture Project exists");
    sqlx::query(
        "INSERT INTO task (
            id, project_id, repo_id, parent_task_id, title, description,
            is_automation, priority, board_position, subtask_order, merge_config,
            metadata_json, error_annotation, blocked_json, failed_json,
            deleted_at, version, created_at, updated_at
         ) VALUES (?, ?, NULL, NULL, ?, NULL, 0, 0, 1.0, NULL, NULL, NULL,
                   NULL, NULL, NULL, NULL, 1, ?, ?)",
    )
    .bind(&task_id)
    .bind(&project_id)
    .bind("Preserve the exact Gate input")
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("fixture Task exists");
    sqlx::query(
        "INSERT INTO task_lifecycle (task_id, state, version, created_at, updated_at)
         VALUES (?, 'ready', 1, ?, ?)",
    )
    .bind(&task_id)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("fixture TaskLifecycle exists");
    let mut implementer_role_id = None;
    for role in ["implementer", "reviewer", "orchestrator", "Revisor técnico"] {
        let role_id = new_uuid_v4();
        if role == "implementer" {
            implementer_role_id = Some(role_id.clone());
        }
        sqlx::query(
            "INSERT INTO task_role (
                id, task_id, role, coordination_mode, policy_json, version,
                created_at, updated_at
             ) VALUES (?, ?, ?, 'independent', '{}', 1, ?, ?)",
        )
        .bind(role_id)
        .bind(&task_id)
        .bind(role)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .expect("fixture TaskRole exists");
    }
    let implementer_role_id = implementer_role_id.expect("implementer TaskRole ID");
    sqlx::query(
        "INSERT INTO work_unit (
            id, task_id, parent_work_unit_id, title, scope, status, role,
            assigned_actor_kind, assigned_actor_id, requires_integration,
            provenance_kind, provenance_id, execution_instructions,
            created_by_kind, created_by_id, version, created_at, updated_at
         ) VALUES (?, ?, NULL, 'Historical scope', 'Preserve its input', 'open',
                   'implementer', NULL, NULL, 0, NULL, NULL, NULL,
                   'human', ?, 1, ?, ?)",
    )
    .bind(&work_unit_id)
    .bind(&task_id)
    .bind(&user_id)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("fixture WorkUnit exists");
    let migration_db = SqliteDb::new(pool.clone());
    let membership = RoleMembershipRepo::add(
        &migration_db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: implementer_role_id,
            actor_kind: ActorKind::Human,
            actor_id: user_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("legacy Human membership exists for the implementer role");
    let legacy_execution_id = new_uuid_v4();
    ExecutionRepo::create(
        &migration_db,
        CreateExecution {
            id: legacy_execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: None,
            actor_ref: Some(crate::ActorRef::Human(user_id.clone())),
            role: "implementer".to_owned(),
            status: ExecutionStatus::Completed,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            harness_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some("historical task-level attempt".to_owned()),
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
    .expect("legacy Execution is recorded before the capability migration");
    sqlx::query(
        "INSERT INTO gate (
            id, task_id, gate_kind, scope_kind, scope_id,
            active_policy_revision, created_at
         ) VALUES (?, ?, 'delivery_acceptance', 'task', ?, NULL, ?)",
    )
    .bind(&gate_id)
    .bind(&task_id)
    .bind(&task_id)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("fixture Gate exists");
    sqlx::query(
        "INSERT INTO gate_policy_revision (
            gate_id, revision, schema_version, policy_json, policy_digest, created_at
         ) VALUES (?, 1, 1, '{}', ?, ?)",
    )
    .bind(&gate_id)
    .bind(&digest_a)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("fixture Gate policy exists");
    sqlx::query("UPDATE gate SET active_policy_revision = 1 WHERE id = ?")
        .bind(&gate_id)
        .execute(&pool)
        .await
        .expect("fixture Gate policy is active");
    sqlx::query(
        "INSERT INTO gate_evaluation (
            id, gate_id, task_id, policy_revision, outcome, input_digest,
            result_json, evaluated_at
         ) VALUES (?, ?, ?, 1, 'unsatisfied', ?, '{}', ?)",
    )
    .bind(&evaluation_id)
    .bind(&gate_id)
    .bind(&task_id)
    .bind(&digest_b)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("fixture GateEvaluation exists");
    sqlx::query(
        "INSERT INTO gate_evaluation_input (
            evaluation_id, task_id, ordinal, input_kind, input_id,
            input_version, input_digest, producer_ref, subject_json, status
         ) VALUES (?, ?, 0, 'work_unit', ?, 1, ?, NULL, '{}', 'open')",
    )
    .bind(&evaluation_id)
    .bind(&task_id)
    .bind(&work_unit_id)
    .bind(&digest_c)
    .execute(&pool)
    .await
    .expect("fixture immutable Gate input exists");

    let old_input: String = sqlx::query_scalar(
        "SELECT json_object(
            'evaluation_id', evaluation_id, 'task_id', task_id, 'ordinal', ordinal,
            'input_kind', input_kind, 'input_id', input_id,
            'input_version', input_version, 'input_digest', input_digest,
            'producer_ref', producer_ref, 'subject_json', subject_json, 'status', status
         ) FROM gate_evaluation_input",
    )
    .fetch_one(&pool)
    .await
    .expect("historical Gate input loads");

    copy_migrations_through(157, migrations.path());
    run_migrations_from(&pool, migrations.path())
        .await
        .expect("database migrates from V148 through V157");

    let migrated_input: String = sqlx::query_scalar(
        "SELECT json_object(
            'evaluation_id', evaluation_id, 'task_id', task_id, 'ordinal', ordinal,
            'input_kind', input_kind, 'input_id', input_id,
            'input_version', input_version, 'input_digest', input_digest,
            'producer_ref', producer_ref, 'subject_json', subject_json, 'status', status
         ) FROM gate_evaluation_input",
    )
    .fetch_one(&pool)
    .await
    .expect("historical Gate input remains readable");
    assert_eq!(migrated_input, old_input);

    let legacy_authority = sqlx::query(
        "SELECT authority.task_role_id, authority.task_role_version,
                authority.configuration_json, authority.capabilities_json,
                authority.membership_id, authority.actor_kind, authority.actor_id,
                authority.source
         FROM execution_task_role_authority authority
         WHERE authority.execution_id = ?",
    )
    .bind(&legacy_execution_id)
    .fetch_one(&pool)
    .await
    .expect("V150 preserves exact historical role authority");
    assert_eq!(
        legacy_authority
            .try_get::<Option<i64>, _>("task_role_version")
            .unwrap(),
        None,
        "the migration does not infer an old TaskRole version"
    );
    assert_eq!(
        legacy_authority
            .try_get::<String, _>("configuration_json")
            .unwrap(),
        "{\"schema_version\":1,\"display_label\":null,\"capabilities\":[],\"rework\":null}"
    );
    assert_eq!(
        legacy_authority
            .try_get::<String, _>("capabilities_json")
            .unwrap(),
        "[]",
        "ordinary historical roles receive a valid empty capability snapshot"
    );
    assert_eq!(
        legacy_authority
            .try_get::<String, _>("membership_id")
            .unwrap(),
        membership.id
    );
    assert_eq!(
        legacy_authority.try_get::<String, _>("actor_kind").unwrap(),
        "human"
    );
    assert_eq!(
        legacy_authority.try_get::<String, _>("actor_id").unwrap(),
        user_id
    );
    assert_eq!(
        legacy_authority.try_get::<String, _>("source").unwrap(),
        "legacy_role_contract"
    );

    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM task_role_capability_migration_audit audit
         JOIN task_role role ON role.id = audit.task_role_id
         WHERE role.task_id = ? AND (
             (role.role = 'reviewer' AND audit.capability = 'formal_review') OR
             (role.role = 'orchestrator' AND audit.capability = 'orchestration')
         )",
    )
    .bind(&task_id)
    .fetch_one(&pool)
    .await
    .expect("legacy capability provenance counts");
    assert_eq!(audit_count, 2);
    let custom_capabilities: String = sqlx::query_scalar(
        "SELECT configuration.configuration_json
         FROM task_role role
         JOIN task_role_capability_configuration configuration
           ON configuration.task_role_id = role.id
         WHERE role.task_id = ? AND role.role = 'Revisor técnico'",
    )
    .bind(&task_id)
    .fetch_one(&pool)
    .await
    .expect("custom TaskRole configuration remains available");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&custom_capabilities)
            .expect("custom configuration JSON"),
        serde_json::json!({
            "schema_version": 1,
            "display_label": null,
            "capabilities": [],
            "rework": null
        }),
        "migration does not infer capabilities for a custom localized role"
    );
}

#[tokio::test]
async fn task_board_revision_migration_preserves_tasks_and_tracks_board_changes() {
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    sqlx::raw_sql(
        r#"
        CREATE TABLE project (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL
        );
        CREATE TABLE task (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
            status TEXT NOT NULL,
            board_position REAL NOT NULL,
            deleted_at TEXT,
            archived_at TEXT
        );
        INSERT INTO project (id, name) VALUES ('project-1', 'Forge');
        INSERT INTO task (id, project_id, status, board_position)
        VALUES ('task-1', 'project-1', 'todo', 1.0);
        "#,
    )
    .execute(&pool)
    .await
    .expect("pre-v57 schema seeds");

    sqlx::raw_sql(include_str!("../migrations/V057__task_board_revision.sql"))
        .execute(&pool)
        .await
        .expect("v57 applies");

    let preserved = sqlx::query_as::<_, (String, String, f64)>(
        "SELECT id, status, board_position FROM task WHERE id = 'task-1'",
    )
    .fetch_one(&pool)
    .await
    .expect("existing task remains");
    assert_eq!(preserved, ("task-1".to_owned(), "todo".to_owned(), 1.0));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT board_revision FROM project WHERE id = 'project-1'",)
            .fetch_one(&pool)
            .await
            .expect("revision loads"),
        0
    );

    sqlx::query("UPDATE task SET status = 'review' WHERE id = 'task-1'")
        .execute(&pool)
        .await
        .expect("status updates");
    sqlx::query(
        "INSERT INTO task (id, project_id, status, board_position) VALUES ('task-2', 'project-1', 'todo', 2.0)",
    )
    .execute(&pool)
    .await
    .expect("task inserts");
    sqlx::query("UPDATE task SET archived_at = '2026-07-22T00:00:00Z' WHERE id = 'task-2'")
        .execute(&pool)
        .await
        .expect("task archives");

    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT board_revision FROM project WHERE id = 'project-1'",)
            .fetch_one(&pool)
            .await
            .expect("revision loads"),
        3
    );
}

#[tokio::test]
async fn notification_repo_crud_and_project_cascade_delete() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_owned(),
        "Notification target",
    )
    .await;

    let notification = NotificationRepo::create(
        &db,
        crate::CreateNotification {
            id: new_uuid_v4(),
            project_id: project_id.clone(),
            task_id: Some(task_id.clone()),
            event_type: "task.blocked".to_owned(),
            title: "Task blocked".to_owned(),
            body: Some("Need input".to_owned()),
            read: false,
            created_at: now.clone(),
        },
    )
    .await
    .expect("notification creates");
    assert!(!notification.read);

    let page = NotificationRepo::list(
        &db,
        NotificationListQuery {
            project_id: Some(project_id.clone()),
            read: Some(false),
            page: page(20),
        },
    )
    .await
    .expect("notifications list");
    assert_eq!(page.items.len(), 1);

    assert_eq!(
        NotificationRepo::unread_count(&db, Some(&project_id))
            .await
            .expect("unread count"),
        1
    );

    let marked = NotificationRepo::mark_read(&db, &notification.id)
        .await
        .expect("mark read");
    assert!(marked.read);
    assert_eq!(
        NotificationRepo::unread_count(&db, Some(&project_id))
            .await
            .expect("unread count after mark read"),
        0
    );

    NotificationRepo::create(
        &db,
        crate::CreateNotification {
            id: new_uuid_v4(),
            project_id: project_id.clone(),
            task_id: Some(task_id.clone()),
            event_type: "review.failed".to_owned(),
            title: "Review failed".to_owned(),
            body: None,
            read: false,
            created_at: now.clone(),
        },
    )
    .await
    .expect("second notification creates");
    NotificationRepo::create(
        &db,
        crate::CreateNotification {
            id: new_uuid_v4(),
            project_id: project_id.clone(),
            task_id: Some(task_id.clone()),
            event_type: "merge.failed".to_owned(),
            title: "Merge failed".to_owned(),
            body: Some("conflict".to_owned()),
            read: false,
            created_at: now,
        },
    )
    .await
    .expect("third notification creates");

    assert_eq!(
        NotificationRepo::mark_all_read(&db, Some(&project_id))
            .await
            .expect("mark all read"),
        2
    );
    assert_eq!(
        NotificationRepo::unread_count(&db, Some(&project_id))
            .await
            .expect("unread count after mark all"),
        0
    );

    NotificationRepo::delete(&db, &notification.id)
        .await
        .expect("notification delete");

    let remaining_before_cascade: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM notification WHERE project_id = ?")
            .bind(&project_id)
            .fetch_one(db.pool())
            .await
            .expect("count notifications before cascade");
    assert_eq!(remaining_before_cascade, 2);

    ProjectRepo::delete(&db, &project_id, None)
        .await
        .expect("project delete cascade");
    let remaining_after_project_delete: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM notification WHERE project_id = ?")
            .bind(&project_id)
            .fetch_one(db.pool())
            .await
            .expect("count notifications after project delete");
    assert_eq!(remaining_after_project_delete, 0);
}

#[tokio::test]
async fn sqlite_repositories_create_update_list_and_get_logs() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;

    let project = ProjectRepo::update(
        &db,
        UpdateProject {
            id: project_id.clone(),
            name: Some("Forge DB".to_owned()),
            settings: None,
            primary_repo_id: None,
            paused_at: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("project updates");
    assert_eq!(project.name, "Forge DB");

    let repo = RepoRepo::update(
        &db,
        UpdateRepo {
            id: repo_id.clone(),
            name: None,
            local_path: None,
            remote_url: None,
            work_mode: None,
            default_branch: Some("trunk".to_owned()),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("repo updates");
    assert_eq!(repo.default_branch, "trunk");

    let skill_id = new_uuid_v4();
    SkillRepo::create(
        &db,
        CreateSkill {
            id: skill_id.clone(),
            project_id: project_id.clone(),
            name: "Rust".to_owned(),
            content: "Use cargo test".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("skill creates");
    let skill = SkillRepo::update(
        &db,
        UpdateSkill {
            id: skill_id,
            name: Some("SQLite".to_owned()),
            content: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("skill updates");
    assert_eq!(skill.name, "SQLite");

    let agent = AgentRepo::update(
        &db,
        UpdateAgent {
            id: agent_id.clone(),
            expected_version: 1,
            name: Some("codex".to_owned()),
            description: None,
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            capabilities_json: None,
            config_json: None,
            daemon_id: None,
            max_concurrent_tasks: None,
            heartbeat_interval_seconds: None,
            max_missed_heartbeats: None,
            status: Some(AgentStatus::Busy),
            last_heartbeat_at: Some(Some(now.clone())),
            is_default: None,
            paused: None,
            prompt_template: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("agent updates");
    assert_eq!(agent.version, 2);

    let task_id = new_uuid_v4();
    TaskRepo::create(
        &db,
        CreateTask {
            id: task_id.clone(),
            project_id: project_id.clone(),
            repo_id: Some(repo_id.clone()),
            repositories: Vec::new(),
            parent_task_id: None,
            subtask_order: None,
            title: "Implement repo".to_owned(),
            description: Some("SQLite".to_owned()),
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 10,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("task creates");
    seed_agent_task_role_member(&db, &task_id, "implementer", &agent_id).await;
    let task = TaskRepo::update(
        &db,
        UpdateTask {
            id: task_id.clone(),
            expected_version: 1,
            title: Some("Implement SQLite repo".to_owned()),
            description: None,
            priority: Some(20),
            merge_config: None,
            error_annotation: None,
            blocked_json: None,
            failed_json: None,
            parent_task_id: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("task updates");
    assert_eq!(task.version, 2);

    let execution_id = new_uuid_v4();
    ExecutionRepo::create(
        &db,
        CreateExecution {
            id: execution_id.clone(),
            task_id: task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: None,
            harness_session_id: None,
            role: "executor".to_string(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some("initial prompt".to_owned()),
            logs_path: Some("logs/run.jsonl".to_owned()),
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
    .expect("execution creates");
    let execution = ExecutionRepo::update(
        &db,
        UpdateExecution {
            id: execution_id.clone(),
            status: Some(ExecutionStatus::Completed),
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: Some(Some("done".to_owned())),
            logs_path: None,
            before_sha: None,
            after_sha: Some(Some("abc123".to_owned())),
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now.clone(),
        },
    )
    .await
    .expect("execution updates");
    assert_eq!(execution.status, ExecutionStatus::Completed);
    assert_eq!(execution.prompt.as_deref(), Some("initial prompt"));
    assert_eq!(execution.summary.as_deref(), Some("done"));
    assert_eq!(
        ExecutionRepo::get_logs_path(&db, &execution_id)
            .await
            .expect("logs path loads"),
        Some("logs/run.jsonl".to_owned())
    );

    let workspace_id = new_uuid_v4();
    let workspace = WorkspaceRepo::create(
        &db,
        CreateWorkspace {
            id: workspace_id.clone(),
            task_id: task_id.clone(),
            repo_id: repo_id.clone(),
            worktree_path: "/tmp/forge/worktrees/task/forge".to_owned(),
            branch: ::workspace::task_branch_name(&task_id),
            status: WorkspaceStatus::Ready,
            before_sha: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("workspace creates");
    assert_eq!(workspace.cleanup_after, None);
    let cleanup_after = "2026-04-14T01:00:00Z".to_owned();
    let workspace =
        WorkspaceRepo::set_cleanup_after(&db, &workspace_id, Some(cleanup_after.clone()), &now)
            .await
            .expect("cleanup deadline sets");
    assert_eq!(workspace.cleanup_after, Some(cleanup_after));
    let pending = WorkspaceRepo::list_pending_cleanup(&db, "2026-04-14T02:00:00Z")
        .await
        .expect("pending cleanup lists");
    assert_eq!(pending.len(), 1);
    let workspace = WorkspaceRepo::mark_cleaned(&db, &workspace_id, &now)
        .await
        .expect("workspace marks cleaned");
    assert_eq!(workspace.status, WorkspaceStatus::Cleaned);
    assert_eq!(workspace.cleanup_after, None);

    assert_eq!(
        ProjectRepo::list(&db, page(10)).await.unwrap().total_count,
        Some(1)
    );
    assert_eq!(
        RepoRepo::list_by_project(&db, &project_id, page(10))
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    assert_eq!(
        SkillRepo::list_by_project(&db, &project_id, page(10))
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    assert_eq!(
        AgentRepo::list(
            &db,
            AgentListQuery {
                status: Some(AgentStatus::Busy),
                executor_type: None,
                capabilities: vec!["rust".to_owned()],
                harness_only: false,
                page: page(10),
            },
        )
        .await
        .unwrap()
        .total_count,
        Some(1)
    );
    assert_eq!(
        TaskRepo::list(
            &db,
            TaskListQuery {
                project_id,
                q: None,
                lifecycle_states: Vec::new(),
                agent_ids: vec![agent_id],
                assignee_types: Vec::new(),
                assignee_ids: Vec::new(),
                priority: Some(20),
                include_cancelled: false,
                include_deleted: false,
                page: page(10),
            },
        )
        .await
        .unwrap()
        .total_count,
        Some(1)
    );
    assert_eq!(
        ExecutionRepo::list_by_task(&db, &task_id, page(10))
            .await
            .unwrap()
            .items
            .len(),
        1
    );
}

#[tokio::test]
async fn workspace_task_id_unique_is_preserved() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_owned(),
        "Workspace owner",
    )
    .await;

    WorkspaceRepo::create(
        &db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            repo_id: repo_id.clone(),
            worktree_path: "/tmp/forge/worktrees/task/one".to_owned(),
            branch: format!("task/{task_id}"),
            status: WorkspaceStatus::Ready,
            before_sha: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("workspace creates");

    let duplicate = WorkspaceRepo::create(
        &db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id,
            repo_id,
            worktree_path: "/tmp/forge/worktrees/task/two".to_owned(),
            branch: "task/duplicate".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: None,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await;

    assert!(duplicate.is_err());
}

#[tokio::test]
async fn next_subtask_order_appends_after_existing_siblings() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let parent_task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_owned(),
        "Parent",
    )
    .await;

    assert_eq!(
        TaskRepo::next_subtask_order(&db, &parent_task_id)
            .await
            .expect("next order loads"),
        0
    );
    let first_order = TaskRepo::next_subtask_order(&db, &parent_task_id)
        .await
        .expect("first order loads");
    seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        Some(&parent_task_id),
        Some(first_order),
        "First",
        &now,
    )
    .await;
    assert_eq!(
        TaskRepo::next_subtask_order(&db, &parent_task_id)
            .await
            .expect("next order loads"),
        1
    );
    let second_order = TaskRepo::next_subtask_order(&db, &parent_task_id)
        .await
        .expect("second order loads");
    seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        Some(&parent_task_id),
        Some(second_order),
        "Second",
        &now,
    )
    .await;

    assert_eq!(
        TaskRepo::next_subtask_order(&db, &parent_task_id)
            .await
            .expect("next order loads"),
        2
    );
}

#[tokio::test]
async fn list_subtasks_ordered_uses_subtask_order_before_tiebreakers() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let parent_task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_owned(),
        "Parent",
    )
    .await;

    seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        Some(&parent_task_id),
        Some(2),
        "Third",
        "2026-04-18T00:00:00Z",
    )
    .await;
    seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        Some(&parent_task_id),
        Some(0),
        "First",
        "2026-04-18T00:02:00Z",
    )
    .await;
    seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        Some(&parent_task_id),
        Some(1),
        "Second",
        "2026-04-18T00:01:00Z",
    )
    .await;

    let titles = TaskRepo::list_subtasks_ordered(&db, &parent_task_id)
        .await
        .expect("subtasks list")
        .into_iter()
        .map(|task| task.title)
        .collect::<Vec<_>>();

    assert_eq!(titles, vec!["First", "Second", "Third"]);
}

#[tokio::test]
async fn reorder_subtasks_persists_and_rejects_invalid_orders() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let parent_task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_owned(),
        "Parent",
    )
    .await;
    let first = seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        Some(&parent_task_id),
        Some(0),
        "First",
        "2026-04-18T00:00:00Z",
    )
    .await;
    let second = seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        Some(&parent_task_id),
        Some(1),
        "Second",
        "2026-04-18T00:01:00Z",
    )
    .await;

    let reordered_at = "2026-04-18T00:02:00Z";
    TaskRepo::reorder_subtasks(
        &db,
        &parent_task_id,
        &[second.id.clone(), first.id.clone()],
        reordered_at,
    )
    .await
    .expect("subtasks reorder");

    let ordered = TaskRepo::list_subtasks_ordered(&db, &parent_task_id)
        .await
        .expect("subtasks list");
    assert_eq!(ordered[0].id, second.id);
    assert_eq!(ordered[0].subtask_order, Some(0));
    assert_eq!(ordered[0].updated_at, reordered_at);
    assert_eq!(ordered[1].id, first.id);
    assert_eq!(ordered[1].subtask_order, Some(1));

    let unknown = TaskRepo::reorder_subtasks(
        &db,
        &parent_task_id,
        &[ordered[0].id.clone(), new_uuid_v4()],
        "2026-04-18T00:03:00Z",
    )
    .await;
    assert!(matches!(unknown, Err(DbError::NotFound)));

    let mismatched_length = TaskRepo::reorder_subtasks(
        &db,
        &parent_task_id,
        &[ordered[0].id.clone()],
        "2026-04-18T00:04:00Z",
    )
    .await;
    assert!(matches!(mismatched_length, Err(DbError::InvalidTransition)));
}

#[tokio::test]
async fn task_list_orders_equal_board_positions_by_created_at() {
    let db = sqlite_db().await;
    let (project_id, repo_id, _agent_id) = seed_project_repo_agent(&db).await;
    let later = seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        None,
        None,
        "Later",
        "2026-04-18T00:01:00Z",
    )
    .await;
    let earlier = seed_ordered_task(
        &db,
        &project_id,
        &repo_id,
        None,
        None,
        "Earlier",
        "2026-04-18T00:00:00Z",
    )
    .await;
    for task_id in [&later.id, &earlier.id] {
        sqlx::query("UPDATE task SET board_position = 10.0 WHERE id = ?")
            .bind(task_id)
            .execute(db.pool())
            .await
            .expect("board position updates");
    }

    let page = TaskRepo::list(
        &db,
        TaskListQuery {
            project_id,
            q: None,
            lifecycle_states: Vec::new(),
            agent_ids: Vec::new(),
            assignee_types: Vec::new(),
            assignee_ids: Vec::new(),
            priority: None,
            include_cancelled: false,
            include_deleted: false,
            page: PageRequest {
                cursor: None,
                limit: 10,
                include_total: false,
                sort_by: SortBy::BoardPosition,
                sort_order: SortOrder::Asc,
            },
        },
    )
    .await
    .expect("tasks list");

    assert_eq!(page.items[0].id, earlier.id);
    assert_eq!(page.items[1].id, later.id);
}

#[tokio::test]
async fn sqlite_repositories_enforce_versions_and_cursors() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = new_uuid_v4();
    TaskRepo::create(
        &db,
        CreateTask {
            id: task_id.clone(),
            project_id,
            repo_id: Some(repo_id),
            repositories: Vec::new(),
            parent_task_id: None,
            subtask_order: None,
            title: "Claim me".to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("task creates");
    seed_agent_task_role_member(&db, &task_id, "implementer", &agent_id).await;

    let bad_update = TaskRepo::update(
        &db,
        UpdateTask {
            id: task_id.clone(),
            expected_version: 99,
            title: Some("stale".to_owned()),
            description: None,
            priority: None,
            merge_config: None,
            error_annotation: None,
            blocked_json: None,
            failed_json: None,
            parent_task_id: None,
            updated_at: now.clone(),
        },
    )
    .await;
    assert!(matches!(bad_update, Err(DbError::VersionConflict)));

    let invalid_cursor = ProjectRepo::list(
        &db,
        PageRequest {
            cursor: Some("not-base64-json".to_owned()),
            limit: 10,
            include_total: false,
            sort_by: SortBy::Id,
            sort_order: SortOrder::Asc,
        },
    )
    .await;
    assert!(matches!(invalid_cursor, Err(DbError::InvalidCursor)));
}

#[tokio::test]
async fn agent_active_execution_count_counts_only_exact_running_executions() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_authorized_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "in_progress".to_owned(),
        "active Task with role membership",
    )
    .await;
    let now = now_rfc3339();
    let role = TaskRoleRepo::create(
        &db,
        CreateTaskRole {
            id: new_uuid_v4(),
            task_id: task_id.clone(),
            role: "executor".to_owned(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            policy_json: "{}".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("TaskRole creates");
    RoleMembershipRepo::add(
        &db,
        CreateRoleMembership {
            id: new_uuid_v4(),
            task_role_id: role.id,
            actor_kind: ActorKind::Agent,
            actor_id: agent_id.clone(),
            status: RoleMembershipStatus::Active,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("active Agent RoleMembership creates");

    let executor_config_snapshot_json = authorized_agent_execution_snapshot(&db, &agent_id).await;

    // Lifecycle and membership describe the Task and its participants; neither
    // means that the Agent currently has work in progress.
    assert_eq!(
        AgentRepo::count_running_executions(&db, &agent_id)
            .await
            .unwrap(),
        0
    );

    let execution = ExecutionRepo::create(
        &db,
        CreateExecution {
            id: new_uuid_v4(),
            task_id,
            agent_id: Some(agent_id.clone()),
            actor_ref: Some(crate::ActorRef::Agent(agent_id.clone())),
            harness_session_id: None,
            role: "executor".to_owned(),
            status: ExecutionStatus::Running,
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
            error: None,
            executor_config_snapshot_json: Some(executor_config_snapshot_json),
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("Agent Execution starts");

    assert_eq!(
        AgentRepo::count_running_executions(&db, &agent_id)
            .await
            .unwrap(),
        1
    );

    ExecutionRepo::update(
        &db,
        UpdateExecution {
            id: execution.id,
            status: Some(ExecutionStatus::Completed),
            stop_reason: None,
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
            error: None,
            executor_config_snapshot_json: None,
            updated_at: now,
        },
    )
    .await
    .expect("Agent Execution completes");
    assert_eq!(
        AgentRepo::count_running_executions(&db, &agent_id)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn agent_task_list_uses_execution_history() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let executed_task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "done".to_owned(),
        "executed task",
    )
    .await;
    seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "done".to_owned(),
        "assigned only task",
    )
    .await;
    let now = now_rfc3339();
    ExecutionRepo::create(
        &db,
        CreateExecution {
            id: new_uuid_v4(),
            task_id: executed_task_id.clone(),
            agent_id: Some(agent_id.clone()),
            actor_ref: None,
            harness_session_id: None,
            role: "coder".to_owned(),
            status: ExecutionStatus::Completed,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: Some(now.clone()),
            parent_execution_id: None,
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
            updated_at: now,
        },
    )
    .await
    .expect("execution creates");

    let page = TaskRepo::list_by_executing_agent(
        &db,
        AgentTaskListQuery {
            agent_id,
            include_cancelled: true,
            include_deleted: false,
            page: PageRequest {
                cursor: None,
                limit: 10,
                include_total: true,
                sort_by: SortBy::UpdatedAt,
                sort_order: SortOrder::Desc,
            },
        },
    )
    .await
    .expect("agent task list loads");

    assert_eq!(page.total_count, Some(1));
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, executed_task_id);
}

#[tokio::test]
async fn test_add_dependency_success() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let dependency_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_string(),
        "Dependency",
    )
    .await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_string(),
        "Dependent",
    )
    .await;

    TaskDependencyRepo::add_dependency(&db, &task_id, &dependency_id, &now)
        .await
        .expect("dependency adds");

    assert_eq!(
        TaskDependencyRepo::list_dependencies(&db, &task_id)
            .await
            .expect("dependencies list"),
        vec![dependency_id.clone()]
    );
    assert_eq!(
        TaskDependencyRepo::list_dependents(&db, &dependency_id)
            .await
            .expect("dependents list"),
        vec![task_id]
    );
}

#[tokio::test]
async fn test_add_dependency_cycle_rejected() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let first_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "todo".to_string(),
        "First",
    )
    .await;
    let second_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_string(),
        "Second",
    )
    .await;

    TaskDependencyRepo::add_dependency(&db, &second_id, &first_id, &now)
        .await
        .expect("initial dependency adds");
    let result = TaskDependencyRepo::add_dependency(&db, &first_id, &second_id, &now).await;

    assert!(matches!(result, Err(DbError::CycleDetected)));
}

#[tokio::test]
async fn test_unsatisfied_dependencies_empty_when_done() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let dependency_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "done".to_string(),
        "Dependency",
    )
    .await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        None,
        "todo".to_string(),
        "Dependent",
    )
    .await;
    TaskDependencyRepo::add_dependency(&db, &task_id, &dependency_id, &now)
        .await
        .expect("dependency adds");

    assert!(TaskDependencyRepo::unsatisfied_dependencies(&db, &task_id)
        .await
        .expect("unsatisfied dependencies list")
        .is_empty());
}

// ── User / RefreshToken tests ──────────────────────────────────────────────

async fn seed_user(db: &SqliteDb) -> String {
    let now = now_rfc3339();
    let id = new_uuid_v4();
    let user = User {
        id: id.clone(),
        email: format!("user-{}@example.com", id),
        password_hash: "hash".to_owned(),
        display_name: None,
        is_admin: false,
        created_at: now.clone(),
        updated_at: now,
    };
    UserRepo::create_user(db, &user).await.expect("seed user");
    id
}

#[tokio::test]
async fn pr7_migration_preserves_legacy_plan_history_and_maps_only_verifiable_authorship() {
    use sha2::Digest as _;

    let migration_dir = tempfile::tempdir().expect("migration directory creates");
    let source_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    for entry in std::fs::read_dir(&source_dir).expect("migration source reads") {
        let path = entry.expect("migration entry reads").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("sql") {
            continue;
        }
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("migration filename is UTF-8");
        let version = filename
            .strip_prefix('V')
            .and_then(|version| version.split_once("__"))
            .and_then(|(version, _)| version.parse::<i64>().ok())
            .expect("migration name has a version");
        if version < 98 {
            std::fs::copy(&path, migration_dir.path().join(filename))
                .expect("legacy migration copies");
        }
    }

    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    crate::run_migrations_from(&pool, migration_dir.path())
        .await
        .expect("database migrates through V097");
    let db = SqliteDb::new(pool);
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_legacy_task_before_lifecycle(
        &db,
        &project_id,
        &repo_id,
        "todo",
        "Legacy plan migration",
    )
    .await;
    let user_id = seed_user(&db).await;
    let now = now_rfc3339();
    let execution_id = new_uuid_v4();
    // This test deliberately builds the pre-V098 history schema. Seed a
    // historical row with its retired Purpose directly instead of using the
    // current Execution writer, whose public model has no Purpose field.
    sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, purpose, status, actor_kind, actor_id,
            created_at, updated_at
         ) VALUES (?, ?, ?, 'planner', 'plan', 'completed', 'agent', ?, ?, ?)",
    )
    .bind(&execution_id)
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("historical Plan Execution creates with its retired Purpose");

    let markdown = "# Durable plan\n- [ ] implement\n";
    let digest = hex::encode(sha2::Sha256::digest(markdown.as_bytes()));
    let approved_markdown = markdown.to_owned();
    for (id, revision, checkpoint, content, content_digest, source_execution_id) in [
        (
            "legacy-planner-ready",
            1_i64,
            "planner_ready",
            markdown,
            digest.as_str(),
            Some(execution_id.as_str()),
        ),
        (
            "legacy-approved",
            2_i64,
            "approved",
            approved_markdown.as_str(),
            digest.as_str(),
            None,
        ),
        (
            "legacy-no-author",
            3_i64,
            "final",
            "# Unattributed\n",
            "unattributed-digest",
            None,
        ),
    ] {
        sqlx::query(
            "INSERT INTO task_plan_revision (
                id, task_id, revision, checkpoint, markdown, content_digest,
                checklist_json, warnings_json, source_execution_id, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, '[]', '[]', ?, ?)",
        )
        .bind(id)
        .bind(&task_id)
        .bind(revision)
        .bind(checkpoint)
        .bind(content)
        .bind(content_digest)
        .bind(source_execution_id)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("legacy plan revision inserts");
    }
    sqlx::query(
        "INSERT INTO task_plan_approval (
            id, task_id, plan_revision_id, content_digest, principal_type,
            principal_id, decision, reason, created_at
         ) VALUES ('legacy-approval-event', ?, 'legacy-approved', ?, 'user', ?, 'approved', NULL, ?)",
    )
    .bind(&task_id)
    .bind(&digest)
    .bind(&user_id)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("legacy approval remains historical data");

    std::fs::copy(
        source_dir.join("V098__planning_execution_artifacts.sql"),
        migration_dir
            .path()
            .join("V098__planning_execution_artifacts.sql"),
    )
    .expect("V098 migration copies");
    crate::run_migrations_from(db.pool(), migration_dir.path())
        .await
        .expect("V098 converts verified plan history in the migration transaction");

    let revisions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_plan_revision")
        .fetch_one(db.pool())
        .await
        .expect("legacy revisions remain");
    let approvals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_plan_approval")
        .fetch_one(db.pool())
        .await
        .expect("legacy approvals remain");
    assert_eq!(revisions, 3);
    assert_eq!(approvals, 1);

    let migrated_id: String = sqlx::query_scalar(
        "SELECT artifact_id FROM legacy_task_plan_artifact_migration
         WHERE plan_revision_id = 'legacy-planner-ready'",
    )
    .fetch_one(db.pool())
    .await
    .expect("planner result mapping exists");
    let approved_id: String = sqlx::query_scalar(
        "SELECT artifact_id FROM legacy_task_plan_artifact_migration
         WHERE plan_revision_id = 'legacy-approved'",
    )
    .fetch_one(db.pool())
    .await
    .expect("approval mapping exists");
    assert_eq!(migrated_id, approved_id, "approval maps to authored output");

    let migrated = sqlx::query(
        "SELECT a.task_id, a.kind, a.content, a.digest,
                p.execution_id, e.actor_kind, e.actor_id
         FROM artifact a
         JOIN artifact_execution_producer p ON p.artifact_id = a.id
         JOIN execution e ON e.id = p.execution_id
         WHERE a.id = ?",
    )
    .bind(&migrated_id)
    .fetch_one(db.pool())
    .await
    .expect("generic Artifact loads");
    assert_eq!(migrated.get::<String, _>("task_id"), task_id);
    assert_eq!(migrated.get::<String, _>("kind"), "plan");
    assert_eq!(migrated.get::<String, _>("content"), markdown);
    assert_eq!(migrated.get::<String, _>("digest"), digest);
    assert_eq!(migrated.get::<String, _>("execution_id"), execution_id);
    assert_eq!(migrated.get::<String, _>("actor_kind"), "agent");
    assert_eq!(migrated.get::<String, _>("actor_id"), agent_id);

    let statuses: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT plan_revision_id, migration_status, artifact_id
         FROM legacy_task_plan_artifact_migration ORDER BY plan_revision_id",
    )
    .fetch_all(db.pool())
    .await
    .expect("migration audit loads");
    assert_eq!(statuses[0].0, "legacy-approved");
    assert_eq!(statuses[0].1, "mapped_duplicate");
    assert_eq!(statuses[0].2.as_deref(), Some(migrated_id.as_str()));
    assert_eq!(statuses[1].0, "legacy-no-author");
    assert_eq!(statuses[1].1, "source_execution_missing");
    assert!(
        statuses[1].2.is_none(),
        "unattributed content gets no fake producer"
    );
    assert_eq!(statuses[2].0, "legacy-planner-ready");
    assert_eq!(statuses[2].1, "migrated");

    std::fs::copy(
        source_dir.join("V125__preserve_and_remove_v081_task_plan_storage.sql"),
        migration_dir
            .path()
            .join("V125__preserve_and_remove_v081_task_plan_storage.sql"),
    )
    .expect("V125 migration copies");
    crate::run_migrations_from(db.pool(), migration_dir.path())
        .await
        .expect("V125 archives exact V081 history before dropping its schema");
    let archived_plan: (String, String) = sqlx::query_as(
        "SELECT source_identity, row_json FROM pr13_legacy_record_history
         WHERE source_table = 'task_plan_revision'
           AND source_identity = 'legacy-no-author'",
    )
    .fetch_one(db.pool())
    .await
    .expect("unattributed V081 row survives in the immutable archive");
    assert_eq!(archived_plan.0, "legacy-no-author");
    let archived_plan: serde_json::Value =
        serde_json::from_str(&archived_plan.1).expect("archived plan JSON parses");
    assert_eq!(archived_plan["markdown"], "# Unattributed\n");
    assert_eq!(archived_plan["content_digest"], "unattributed-digest");
    let archived_approval: String = sqlx::query_scalar(
        "SELECT row_json FROM pr13_legacy_record_history
         WHERE source_table = 'task_plan_approval'
           AND source_identity = 'legacy-approval-event'",
    )
    .fetch_one(db.pool())
    .await
    .expect("V081 approval history is preserved");
    let archived_approval: serde_json::Value =
        serde_json::from_str(&archived_approval).expect("archived approval JSON parses");
    assert_eq!(archived_approval["principal_id"], user_id);
    assert_eq!(archived_approval["decision"], "approved");
    let retained_ledger_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM legacy_task_plan_artifact_migration
         WHERE plan_revision_id IN ('legacy-planner-ready', 'legacy-approved', 'legacy-no-author')",
    )
    .fetch_one(db.pool())
    .await
    .expect("V098 provenance ledger remains queryable");
    assert_eq!(retained_ledger_rows, 3);
    let removed_sources: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
         AND name IN ('task_plan_revision', 'task_plan_approval', 'review_evidence_bundle')",
    )
    .fetch_one(db.pool())
    .await
    .expect("V081 sources are removed");
    assert_eq!(removed_sources, 0);
}

#[tokio::test]
async fn user_crud() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let user = User {
        id: new_uuid_v4(),
        email: "crud@example.com".to_owned(),
        password_hash: "hash".to_owned(),
        display_name: Some("Test User".to_owned()),
        is_admin: false,
        created_at: now.clone(),
        updated_at: now,
    };

    UserRepo::create_user(&db, &user)
        .await
        .expect("creates user");

    let by_id = UserRepo::get_user_by_id(&db, &user.id)
        .await
        .expect("no error")
        .expect("user exists");
    assert_eq!(by_id.email, user.email);
    assert_eq!(by_id.display_name.as_deref(), Some("Test User"));

    let by_email = UserRepo::get_user_by_email(&db, &user.email)
        .await
        .expect("no error")
        .expect("user found by email");
    assert_eq!(by_email.id, user.id);

    let deleted = UserRepo::delete_user(&db, &user.id)
        .await
        .expect("no error");
    assert!(deleted);

    let gone = UserRepo::get_user_by_id(&db, &user.id)
        .await
        .expect("no error");
    assert!(gone.is_none());
}

#[tokio::test]
async fn user_email_uniqueness() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let make_user = |id: String| User {
        id,
        email: "dup@example.com".to_owned(),
        password_hash: "hash".to_owned(),
        display_name: None,
        is_admin: false,
        created_at: now.clone(),
        updated_at: now.clone(),
    };

    UserRepo::create_user(&db, &make_user(new_uuid_v4()))
        .await
        .expect("first user creates");
    let err = UserRepo::create_user(&db, &make_user(new_uuid_v4())).await;
    assert!(err.is_err(), "duplicate email must fail");
}

#[tokio::test]
async fn refresh_token_lifecycle() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let user_id = seed_user(&db).await;

    let token = RefreshToken {
        id: new_uuid_v4(),
        user_id: user_id.clone(),
        token_hash: "hash-abc".to_owned(),
        family_id: "family-1".to_owned(),
        expires_at: "2099-01-01T00:00:00Z".to_owned(),
        created_at: now,
    };
    RefreshTokenRepo::create_refresh_token(&db, &token)
        .await
        .expect("creates token");

    let found = RefreshTokenRepo::delete_refresh_token_by_hash(&db, "hash-abc")
        .await
        .expect("no error")
        .expect("token returned on first delete");
    assert_eq!(found.user_id, user_id);

    let not_found = RefreshTokenRepo::delete_refresh_token_by_hash(&db, "hash-abc")
        .await
        .expect("no error");
    assert!(not_found.is_none(), "token must not exist after deletion");
}

#[tokio::test]
async fn refresh_token_concurrent_single_winner() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let user_id = seed_user(&db).await;

    let token = RefreshToken {
        id: new_uuid_v4(),
        user_id,
        token_hash: "race-hash".to_owned(),
        family_id: "family-race".to_owned(),
        expires_at: "2099-01-01T00:00:00Z".to_owned(),
        created_at: now,
    };
    RefreshTokenRepo::create_refresh_token(&db, &token)
        .await
        .expect("creates token");

    // Two concurrent DELETE RETURNING on the same hash: exactly one wins.
    let (r1, r2) = tokio::join!(
        RefreshTokenRepo::delete_refresh_token_by_hash(&db, "race-hash"),
        RefreshTokenRepo::delete_refresh_token_by_hash(&db, "race-hash"),
    );
    let r1 = r1.expect("no error on r1");
    let r2 = r2.expect("no error on r2");

    let winners = [r1.is_some(), r2.is_some()].iter().filter(|&&b| b).count();
    assert_eq!(
        winners, 1,
        "exactly one concurrent caller must win the token"
    );
}

#[tokio::test]
async fn refresh_token_family_revocation() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let user_id = seed_user(&db).await;

    for i in 0..3 {
        RefreshTokenRepo::create_refresh_token(
            &db,
            &RefreshToken {
                id: new_uuid_v4(),
                user_id: user_id.clone(),
                token_hash: format!("fam-hash-{i}"),
                family_id: "family-revoke".to_owned(),
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                created_at: now.clone(),
            },
        )
        .await
        .expect("creates token");
    }
    RefreshTokenRepo::create_refresh_token(
        &db,
        &RefreshToken {
            id: new_uuid_v4(),
            user_id: user_id.clone(),
            token_hash: "other-fam-hash".to_owned(),
            family_id: "family-other".to_owned(),
            expires_at: "2099-01-01T00:00:00Z".to_owned(),
            created_at: now,
        },
    )
    .await
    .expect("creates other token");

    let deleted = RefreshTokenRepo::delete_refresh_tokens_by_family(&db, "family-revoke")
        .await
        .expect("no error");
    assert_eq!(deleted, 3);

    let remaining = RefreshTokenRepo::get_refresh_tokens_by_user(&db, &user_id)
        .await
        .expect("no error");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].family_id, "family-other");
}

#[tokio::test]
async fn refresh_token_expired_cleanup() {
    let db = sqlite_db().await;
    let now = now_rfc3339();
    let user_id = seed_user(&db).await;

    RefreshTokenRepo::create_refresh_token(
        &db,
        &RefreshToken {
            id: new_uuid_v4(),
            user_id: user_id.clone(),
            token_hash: "expired-hash".to_owned(),
            family_id: "family-exp".to_owned(),
            expires_at: "2020-01-01T00:00:00Z".to_owned(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("creates expired token");

    RefreshTokenRepo::create_refresh_token(
        &db,
        &RefreshToken {
            id: new_uuid_v4(),
            user_id: user_id.clone(),
            token_hash: "valid-hash".to_owned(),
            family_id: "family-valid".to_owned(),
            expires_at: "2099-01-01T00:00:00Z".to_owned(),
            created_at: now,
        },
    )
    .await
    .expect("creates valid token");

    let cleaned = RefreshTokenRepo::delete_expired_refresh_tokens(&db)
        .await
        .expect("no error");
    assert_eq!(cleaned, 1);

    let remaining = RefreshTokenRepo::get_refresh_tokens_by_user(&db, &user_id)
        .await
        .expect("no error");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].token_hash, "valid-hash");
}

#[tokio::test]
async fn test_normalize_failure_kinds_migration_backfill() {
    let temp = tempfile::tempdir().expect("migration fixture temp directory");
    let baseline_dir = temp.path().join("v055");
    let normalized_dir = temp.path().join("v056");
    fs::create_dir_all(&baseline_dir).expect("V055 migration directory");
    fs::create_dir_all(&normalized_dir).expect("V056 migration directory");
    copy_migrations_through(55, &baseline_dir);
    copy_migrations_through(56, &normalized_dir);
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations_from(&pool, &baseline_dir)
        .await
        .expect("legacy V055 baseline");

    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO project (id, name, settings, created_at, updated_at)
         VALUES ('p', 'Failure kinds', '{}', ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("legacy Project");
    sqlx::query(
        "INSERT INTO repo (
             id, project_id, name, remote_url, local_path, work_mode,
             default_branch, created_at, updated_at
         ) VALUES ('r', 'p', 'repo', 'https://example.invalid/repo.git',
                  '/tmp/repo', 'direct_merge', 'main', ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("legacy Repo");

    // Seed genuine pre-V056 rows, then let V056 normalize only mapped values.
    let insert =
        |id: &str, error_annotation: Option<&str>, blocked: Option<&str>, failed: Option<&str>| {
            sqlx::query(
                "INSERT INTO task (
                 id, project_id, repo_id, title, status, error_annotation,
                 blocked_json, failed_json, created_at, updated_at
             ) VALUES (?, 'p', 'r', 'legacy', 'blocked', ?, ?, ?, ?, ?)",
            )
            .bind(id.to_owned())
            .bind(error_annotation.map(str::to_owned))
            .bind(blocked.map(str::to_owned))
            .bind(failed.map(str::to_owned))
            .bind(now.clone())
            .bind(now.clone())
        };
    insert(
        "t-alias",
        Some(r#"{"type":"retry_budget_exhausted","blocking_reason":"x"}"#),
        None,
        None,
    )
    .execute(&pool)
    .await
    .expect("alias row inserts");
    insert(
        "t-prose",
        None,
        Some(r#"{"reason":"review retry budget exhausted after 3 attempts","created_at":"2026-01-01T00:00:00Z"}"#),
        None,
    )
    .execute(&pool)
    .await
    .expect("prose row inserts");
    insert(
        "t-crash",
        Some(r#"{"type":"crash","message":"boom"}"#),
        None,
        Some(r#"{"reason":"crashed","created_at":"2026-01-01T00:00:00Z","kind":"crash"}"#),
    )
    .execute(&pool)
    .await
    .expect("crash row inserts");
    insert(
        "t-malformed",
        Some("{not json"),
        Some("also not json"),
        None,
    )
    .execute(&pool)
    .await
    .expect("malformed row inserts");
    insert(
        "t-unknown",
        None,
        Some(r#"{"reason":"strange","created_at":"2026-01-01T00:00:00Z","kind":"从未见过"}"#),
        None,
    )
    .execute(&pool)
    .await
    .expect("unknown row inserts");

    run_migrations_from(&pool, &normalized_dir)
        .await
        .expect("V056 normalization migration applies");

    let field = |id: &str, column: &str| {
        let sql = format!("SELECT {column} FROM task WHERE id = ?");
        let pool = pool.clone();
        let id = id.to_owned();
        async move {
            sqlx::query_scalar::<_, Option<String>>(&sql)
                .bind(id)
                .fetch_one(&pool)
                .await
                .expect("row fetches")
        }
    };

    // Alias type renamed.
    let annotation = field("t-alias", "error_annotation").await.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&annotation).unwrap()["type"],
        "retry_exhausted"
    );
    // Prose-only row gains the structured kind; other fields untouched.
    let blocked = field("t-prose", "blocked_json").await.unwrap();
    let blocked: serde_json::Value = serde_json::from_str(&blocked).unwrap();
    assert_eq!(blocked["kind"], "retry_exhausted");
    assert_eq!(
        blocked["reason"],
        "review retry budget exhausted after 3 attempts"
    );
    // crash maps to executor_failed in both carriers.
    let annotation = field("t-crash", "error_annotation").await.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&annotation).unwrap()["type"],
        "executor_failed"
    );
    let failed = field("t-crash", "failed_json").await.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&failed).unwrap()["kind"],
        "executor_failed"
    );
    // Malformed JSON is untouched.
    assert_eq!(
        field("t-malformed", "error_annotation").await.as_deref(),
        Some("{not json")
    );
    assert_eq!(
        field("t-malformed", "blocked_json").await.as_deref(),
        Some("also not json")
    );
    // Unmappable kinds are untouched (they deserialize to Unknown at read time).
    let blocked = field("t-unknown", "blocked_json").await.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&blocked).unwrap()["kind"],
        "从未见过"
    );
}

#[tokio::test]
async fn domain_event_claims_are_ordered_replay_safe_and_deduplicated() {
    let db = sqlite_db().await;
    let created_at = "2026-08-12T20:00:00Z".to_owned();
    let first = CreateDomainEvent {
        id: "event-first".to_owned(),
        event_type: "task.transitioned".to_owned(),
        entity_type: "task".to_owned(),
        entity_id: "task-1".to_owned(),
        actor_type: "system".to_owned(),
        actor_id: None,
        scope_type: "task".to_owned(),
        scope_id: "task-1".to_owned(),
        correlation_id: "corr-1".to_owned(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some("task-transition:1".to_owned()),
        payload_json: r#"{"to_state":"review"}"#.to_owned(),
        created_at: created_at.clone(),
    };
    let first_row = DomainEventRepo::append_event(&db, first.clone())
        .await
        .expect("first event appends");
    let duplicate = DomainEventRepo::append_event(
        &db,
        CreateDomainEvent {
            id: "event-duplicate".to_owned(),
            payload_json: r#"{"to_state":"review"}"#.to_owned(),
            ..first
        },
    )
    .await
    .expect("dedupe returns the committed event");
    assert_eq!(duplicate.id, first_row.id);
    let conflicting_dedupe = DomainEventRepo::append_event(
        &db,
        CreateDomainEvent {
            id: "event-conflicting-dedupe".to_owned(),
            event_type: "task.transitioned".to_owned(),
            entity_type: "task".to_owned(),
            entity_id: "task-other".to_owned(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: "task-other".to_owned(),
            correlation_id: "corr-other".to_owned(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some("task-transition:1".to_owned()),
            payload_json: "{}".to_owned(),
            created_at: "2026-08-12T20:00:01Z".to_owned(),
        },
    )
    .await;
    assert!(matches!(conflicting_dedupe, Err(DbError::Check(_))));

    let second = DomainEventRepo::append_event(
        &db,
        CreateDomainEvent {
            id: "event-second".to_owned(),
            event_type: "task.transitioned".to_owned(),
            entity_type: "task".to_owned(),
            entity_id: "task-2".to_owned(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: "task-2".to_owned(),
            correlation_id: "corr-2".to_owned(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some("task-transition:2".to_owned()),
            payload_json: "{}".to_owned(),
            created_at,
        },
    )
    .await
    .expect("second event appends");

    let claim_input = |owner: &str, now: &str, leased_until: &str| ClaimDomainEvents {
        consumer_name: "projection".to_owned(),
        lease_owner: owner.to_owned(),
        now: now.to_owned(),
        leased_until: leased_until.to_owned(),
        limit: 10,
    };
    let claimed = DomainEventRepo::claim_event_batch(
        &db,
        claim_input("worker-a", "2026-08-12T20:01:00Z", "2026-08-12T20:02:00Z"),
    )
    .await
    .expect("events claim");
    assert_eq!(
        claimed
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        ["event-first", "event-second"]
    );

    let second_out_of_order = DomainEventRepo::complete_claimed_event(
        &db,
        CompleteDomainEvent {
            consumer_name: "projection".to_owned(),
            lease_owner: "worker-a".to_owned(),
            event_sequence: second.sequence,
            event_id: second.id.clone(),
            dedupe_key: second.dedupe_key.clone().unwrap(),
            completed_at: "2026-08-12T20:01:01Z".to_owned(),
        },
    )
    .await;
    assert!(second_out_of_order.is_err(), "cursor must remain ordered");

    assert!(DomainEventRepo::complete_claimed_event(
        &db,
        CompleteDomainEvent {
            consumer_name: "projection".to_owned(),
            lease_owner: "worker-a".to_owned(),
            event_sequence: first_row.sequence,
            event_id: first_row.id.clone(),
            dedupe_key: first_row.dedupe_key.clone().unwrap(),
            completed_at: "2026-08-12T20:01:02Z".to_owned(),
        },
    )
    .await
    .expect("first event completes"));
    assert!(DomainEventRepo::complete_claimed_event(
        &db,
        CompleteDomainEvent {
            consumer_name: "projection".to_owned(),
            lease_owner: "worker-a".to_owned(),
            event_sequence: second.sequence,
            event_id: second.id.clone(),
            dedupe_key: second.dedupe_key.clone().unwrap(),
            completed_at: "2026-08-12T20:01:03Z".to_owned(),
        },
    )
    .await
    .expect("second event completes"));
    assert_eq!(
        DomainEventRepo::get_consumer_cursor(&db, "projection")
            .await
            .unwrap()
            .unwrap()
            .last_sequence,
        second.sequence
    );
    assert!(!DomainEventRepo::complete_claimed_event(
        &db,
        CompleteDomainEvent {
            consumer_name: "projection".to_owned(),
            lease_owner: "worker-a".to_owned(),
            event_sequence: second.sequence,
            event_id: second.id.clone(),
            dedupe_key: "task-transition:2".to_owned(),
            completed_at: "2026-08-12T20:01:04Z".to_owned(),
        },
    )
    .await
    .expect("duplicate completion is idempotent"));

    // A live lease at the cursor head blocks later sequences from being
    // claimed by another worker; otherwise that worker could never
    // checkpoint its out-of-order receipt.
    let third = DomainEventRepo::append_event(
        &db,
        CreateDomainEvent {
            id: "event-third".to_owned(),
            event_type: "task.transitioned".to_owned(),
            entity_type: "task".to_owned(),
            entity_id: "task-3".to_owned(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: "task-3".to_owned(),
            correlation_id: "corr-3".to_owned(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some("task-transition:3".to_owned()),
            payload_json: "{}".to_owned(),
            created_at: "2026-08-12T20:01:05Z".to_owned(),
        },
    )
    .await
    .expect("third event appends");
    let fourth = DomainEventRepo::append_event(
        &db,
        CreateDomainEvent {
            id: "event-fourth".to_owned(),
            event_type: "task.transitioned".to_owned(),
            entity_type: "task".to_owned(),
            entity_id: "task-4".to_owned(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: "task-4".to_owned(),
            correlation_id: "corr-4".to_owned(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some("task-transition:4".to_owned()),
            payload_json: "{}".to_owned(),
            created_at: "2026-08-12T20:01:06Z".to_owned(),
        },
    )
    .await
    .expect("fourth event appends");
    let head_claim = DomainEventRepo::claim_event_batch(
        &db,
        claim_input(
            "worker-head",
            "2026-08-12T20:01:07Z",
            "2026-08-12T20:02:07Z",
        ),
    )
    .await
    .expect("head events claim");
    assert_eq!(head_claim.len(), 2);
    assert_eq!(head_claim[0].id, third.id);
    assert_eq!(head_claim[1].id, fourth.id);
    // The same consumer cannot be claimed concurrently by another owner.
    let blocked_claim = DomainEventRepo::claim_event_batch(
        &db,
        claim_input(
            "worker-other",
            "2026-08-12T20:01:08Z",
            "2026-08-12T20:02:08Z",
        ),
    )
    .await
    .expect("blocked claim succeeds");
    assert!(blocked_claim.is_empty());
    assert!(DomainEventRepo::complete_claimed_event(
        &db,
        CompleteDomainEvent {
            consumer_name: "projection".to_owned(),
            lease_owner: "worker-head".to_owned(),
            event_sequence: third.sequence,
            event_id: third.id.clone(),
            dedupe_key: third.dedupe_key.clone().unwrap(),
            completed_at: "2026-08-12T20:01:09Z".to_owned(),
        },
    )
    .await
    .expect("third event completes"));
    assert!(DomainEventRepo::complete_claimed_event(
        &db,
        CompleteDomainEvent {
            consumer_name: "projection".to_owned(),
            lease_owner: "worker-head".to_owned(),
            event_sequence: fourth.sequence,
            event_id: fourth.id.clone(),
            dedupe_key: fourth.dedupe_key.clone().unwrap(),
            completed_at: "2026-08-12T20:01:10Z".to_owned(),
        },
    )
    .await
    .expect("fourth event completes"));

    // Simulate a legacy crash after writing a projection receipt but before
    // checkpointing the cursor. Claiming the next batch must repair the
    // contiguous receipt prefix instead of getting stuck behind event-first.
    sqlx::query(
        "INSERT INTO event_consumer_cursor (consumer_name, last_sequence, version, updated_at)
         VALUES ('repair', 0, 1, ?)",
    )
    .bind("2026-08-12T20:02:00Z")
    .execute(db.pool())
    .await
    .expect("repair cursor inserts");
    sqlx::query(
        "INSERT INTO event_projection_receipt (consumer_name, event_id, dedupe_key, processed_at)
         VALUES ('repair', ?, ?, ?)",
    )
    .bind(&first_row.id)
    .bind(first_row.dedupe_key.as_deref().unwrap())
    .bind("2026-08-12T20:02:00Z")
    .execute(db.pool())
    .await
    .expect("orphan receipt inserts");
    let repaired = DomainEventRepo::claim_event_batch(
        &db,
        ClaimDomainEvents {
            consumer_name: "repair".to_owned(),
            lease_owner: "repair-worker".to_owned(),
            now: "2026-08-12T20:02:01Z".to_owned(),
            leased_until: "2026-08-12T20:03:00Z".to_owned(),
            limit: 1,
        },
    )
    .await
    .expect("repair claim succeeds");
    assert_eq!(repaired.len(), 1);
    assert_eq!(repaired[0].id, second.id);
    assert_eq!(
        DomainEventRepo::get_consumer_cursor(&db, "repair")
            .await
            .unwrap()
            .unwrap()
            .last_sequence,
        first_row.sequence
    );
    assert!(DomainEventRepo::complete_claimed_event(
        &db,
        CompleteDomainEvent {
            consumer_name: "repair".to_owned(),
            lease_owner: "repair-worker".to_owned(),
            event_sequence: second.sequence,
            event_id: second.id.clone(),
            dedupe_key: second.dedupe_key.clone().unwrap(),
            completed_at: "2026-08-12T20:02:02Z".to_owned(),
        },
    )
    .await
    .expect("repaired cursor completes next event"));

    let recovery_db = sqlite_db().await;
    let stale_event = DomainEventRepo::append_event(
        &recovery_db,
        CreateDomainEvent {
            id: "event-stale".to_owned(),
            event_type: "task.transitioned".to_owned(),
            entity_type: "task".to_owned(),
            entity_id: "task-3".to_owned(),
            actor_type: "system".to_owned(),
            actor_id: None,
            scope_type: "task".to_owned(),
            scope_id: "task-3".to_owned(),
            correlation_id: "corr-3".to_owned(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: Some("task-transition:3".to_owned()),
            payload_json: "{}".to_owned(),
            created_at: "2026-08-12T20:03:00Z".to_owned(),
        },
    )
    .await
    .unwrap();
    let first_claim = DomainEventRepo::claim_event_batch(
        &recovery_db,
        ClaimDomainEvents {
            consumer_name: "recovery".to_owned(),
            lease_owner: "worker-a".to_owned(),
            now: "2026-08-12T20:03:01Z".to_owned(),
            leased_until: "2026-08-12T20:03:02Z".to_owned(),
            limit: 1,
        },
    )
    .await
    .unwrap();
    assert_eq!(first_claim[0].id, stale_event.id);
    let second_claim = DomainEventRepo::claim_event_batch(
        &recovery_db,
        ClaimDomainEvents {
            consumer_name: "recovery".to_owned(),
            lease_owner: "worker-b".to_owned(),
            now: "2026-08-12T20:03:03Z".to_owned(),
            leased_until: "2026-08-12T20:03:04Z".to_owned(),
            limit: 1,
        },
    )
    .await
    .unwrap();
    assert_eq!(second_claim[0].id, stale_event.id);
    let stale_completion = DomainEventRepo::complete_claimed_event(
        &recovery_db,
        CompleteDomainEvent {
            consumer_name: "recovery".to_owned(),
            lease_owner: "worker-a".to_owned(),
            event_sequence: stale_event.sequence,
            event_id: stale_event.id.clone(),
            dedupe_key: stale_event.dedupe_key.clone().unwrap(),
            completed_at: "2026-08-12T20:03:03Z".to_owned(),
        },
    )
    .await;
    assert!(matches!(stale_completion, Err(DbError::VersionConflict)));
    assert!(DomainEventRepo::complete_claimed_event(
        &recovery_db,
        CompleteDomainEvent {
            consumer_name: "recovery".to_owned(),
            lease_owner: "worker-b".to_owned(),
            event_sequence: stale_event.sequence,
            event_id: stale_event.id,
            dedupe_key: "task-transition:3".to_owned(),
            completed_at: "2026-08-12T20:03:04Z".to_owned(),
        },
    )
    .await
    .expect("replacement worker completes after lease expiry"));
}

#[tokio::test]
async fn domain_event_append_in_tx_rolls_back_with_the_mutation() {
    let db = sqlite_db().await;
    let event = CreateDomainEvent {
        id: "rolled-back-event".to_owned(),
        event_type: "task.transitioned".to_owned(),
        entity_type: "task".to_owned(),
        entity_id: "task-rollback".to_owned(),
        actor_type: "system".to_owned(),
        actor_id: None,
        scope_type: "task".to_owned(),
        scope_id: "task-rollback".to_owned(),
        correlation_id: "corr-rollback".to_owned(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some("rollback-event".to_owned()),
        payload_json: "{}".to_owned(),
        created_at: "2026-08-12T20:00:00Z".to_owned(),
    };
    let mut transaction = db.pool().begin().await.expect("transaction begins");
    DomainEventRepo::append_event_in_tx(&db, &mut transaction, &event)
        .await
        .expect("event appends inside transaction");
    transaction
        .rollback()
        .await
        .expect("transaction rolls back");
    assert!(DomainEventRepo::get_event(&db, &event.id)
        .await
        .expect("event lookup succeeds")
        .is_none());
}

#[tokio::test]
async fn v141_v144_backfill_dispatch_and_preserve_execution_purpose_history() {
    let migrations = tempfile::TempDir::new().expect("migration temp dir");
    copy_migrations_through(140, migrations.path());
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations_from(&pool, migrations.path())
        .await
        .expect("database migrates through V140");
    let db = SqliteDb::new(pool);
    let now = now_rfc3339();
    let project_id = new_uuid_v4();
    ProjectRepo::create(
        &db,
        CreateProject {
            id: project_id.clone(),
            name: "Purpose retirement".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("project");
    let task_id = new_uuid_v4();
    TaskRepo::create(
        &db,
        CreateTask {
            id: task_id.clone(),
            project_id: project_id.clone(),
            repo_id: None,
            repositories: Vec::new(),
            parent_task_id: None,
            title: "Historical task".to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("task");
    let historical_execution = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
             id, task_id, role, purpose, status, created_at, updated_at
         ) VALUES (?, ?, 'executor', 'implement', 'completed', ?, ?)",
    )
    .bind(&historical_execution)
    .bind(&task_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("historical purpose Execution");

    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    for entry in fs::read_dir(source).expect("migration source") {
        let path = entry.expect("migration entry").path();
        let Some(stem) = path.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some((version, _)) = stem.split_once("__") else {
            continue;
        };
        let version = version
            .strip_prefix('V')
            .expect("migration prefix")
            .parse::<i64>()
            .expect("migration version");
        if (141..=144).contains(&version) {
            fs::copy(
                &path,
                migrations.path().join(path.file_name().expect("filename")),
            )
            .expect("new migration copied");
        }
    }
    run_migrations_from(db.pool(), migrations.path())
        .await
        .expect("database migrates through V144");

    let (state, version): (String, i64) =
        sqlx::query_as("SELECT state, version FROM task_dispatch WHERE task_id = ?")
            .bind(&task_id)
            .fetch_one(db.pool())
            .await
            .expect("dispatch intent backfilled");
    assert_eq!((state.as_str(), version), ("idle", 1));
    let history_purpose: String = sqlx::query_scalar(
        "SELECT purpose FROM pr13_execution_purpose_history WHERE execution_id = ?",
    )
    .bind(&historical_execution)
    .fetch_one(db.pool())
    .await
    .expect("historical purpose preserved");
    assert_eq!(history_purpose, "implement");
    assert!(
        !sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM pragma_table_info('execution') WHERE name = 'purpose'",
        )
        .fetch_one(db.pool())
        .await
        .expect("purpose column lookup")
            != 0
    );
}

#[tokio::test]
async fn task_dispatch_concurrency_guard_rejects_a_fifth_parented_work_unit_execution() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "in_progress".to_owned(),
        "Concurrency guard",
    )
    .await;
    sqlx::query("UPDATE agent_identity SET max_concurrent_tasks = 10 WHERE id = ?")
        .bind(&agent_id)
        .execute(db.pool())
        .await
        .expect("agent capacity widened for fixture");
    let now = now_rfc3339();
    let mut work_unit_ids = Vec::new();
    for index in 0..5 {
        let work_unit_id = new_uuid_v4();
        sqlx::query(
            "INSERT INTO work_unit (
                id, task_id, title, scope, status, role,
                assigned_actor_kind, assigned_actor_id, requires_integration,
                created_by_kind, created_by_id, version, created_at, updated_at
             ) VALUES (?, ?, ?, ?, 'open', 'implementer', 'agent', ?, 0,
                       'agent', ?, 1, ?, ?)",
        )
        .bind(&work_unit_id)
        .bind(&task_id)
        .bind(format!("Guard unit {index}"))
        .bind(format!("scope {index}"))
        .bind(&agent_id)
        .bind(&agent_id)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("WorkUnit fixture");
        work_unit_ids.push(work_unit_id);
    }
    let parent_execution_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, status, actor_kind, actor_id,
            work_unit_id, work_unit_version, created_at, updated_at
         ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 1, ?, ?)",
    )
    .bind(&parent_execution_id)
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&work_unit_ids[4])
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("parent Execution is admitted before reaching the cap");
    sqlx::query(
        "UPDATE execution
         SET status = 'cancelled', stop_reason = 'agent_timeout',
             stopped_by = 'system:recovery', resume_policy = 'manual',
             stopped_at = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(&now)
    .bind(&now)
    .bind(&parent_execution_id)
    .execute(db.pool())
    .await
    .expect("parent is marked for exact Human-directed recovery");
    assert!(
        ExecutionRepo::list_work_unit_recovery_required_candidates(&db)
            .await
            .expect("recovery-required candidates list")
            .iter()
            .any(|candidate| candidate.id == parent_execution_id)
    );

    let preempting_attempt = sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, status, actor_kind, actor_id,
            work_unit_id, work_unit_version, created_at, updated_at
         ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 1, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&work_unit_ids[4])
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect_err("fresh parentless work cannot replace an exact interrupted candidate");
    assert!(preempting_attempt
        .to_string()
        .contains("FORGE_WU_ADMISSION_RECOVERY_PENDING"));

    for work_unit_id in work_unit_ids.iter().take(4) {
        sqlx::query(
            "INSERT INTO execution (
                id, task_id, agent_id, role, status, actor_kind, actor_id,
                work_unit_id, work_unit_version, created_at, updated_at
             ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 1, ?, ?)",
        )
        .bind(new_uuid_v4())
        .bind(&task_id)
        .bind(&agent_id)
        .bind(&agent_id)
        .bind(work_unit_id)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("parentless WorkUnit admission below the ceiling");
    }

    let error = sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, status, actor_kind, actor_id,
            work_unit_id, work_unit_version, parent_execution_id, created_at, updated_at
         ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 1, ?, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&work_unit_ids[4])
    .bind(&parent_execution_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect_err("a parent-bound recovery child also counts toward the Task cap");
    assert!(error
        .to_string()
        .contains("FORGE_WU_ADMISSION_TASK_AT_CAPACITY"));
}

#[tokio::test]
async fn task_dispatch_pause_guard_rejects_a_parented_work_unit_execution() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "in_progress".to_owned(),
        "Paused parent-bound admission",
    )
    .await;
    let now = now_rfc3339();
    let work_unit_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO work_unit (
            id, task_id, title, scope, status, role,
            assigned_actor_kind, assigned_actor_id, requires_integration,
            created_by_kind, created_by_id, version, created_at, updated_at
         ) VALUES (?, ?, 'Paused unit', 'Parent-bound attempt', 'open',
                   'implementer', 'agent', ?, 0, 'agent', ?, 1, ?, ?)",
    )
    .bind(&work_unit_id)
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("WorkUnit fixture");

    let parent_execution_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, status, actor_kind, actor_id,
            work_unit_id, work_unit_version, created_at, updated_at
         ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 1, ?, ?)",
    )
    .bind(&parent_execution_id)
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&work_unit_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("parent Execution is admitted");
    sqlx::query(
        "UPDATE execution
         SET status = 'cancelled', stop_reason = 'crash_recovery',
             stopped_by = 'system:recovery', resume_policy = 'auto',
             stopped_at = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(&now)
    .bind(&now)
    .bind(&parent_execution_id)
    .execute(db.pool())
    .await
    .expect("parent becomes a recovery candidate");

    TaskLifecycleRepo::transition_task_dispatch(
        &db,
        crate::TransitionTaskDispatch {
            task_id: task_id.clone(),
            operation: crate::TaskDispatchOperation::Pause,
            state: crate::TaskDispatchState::Paused,
            expected_intent_version: 1,
            requested_by_kind: "system".to_owned(),
            requested_by_id: None,
            reason: Some("test pause".to_owned()),
            idempotency_key: "pause-parent-bound".to_owned(),
            request_digest: "a".repeat(64),
            receipt_id: new_uuid_v4(),
            created_at: now.clone(),
        },
    )
    .await
    .expect("Task dispatch pauses");

    let error = sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, status, actor_kind, actor_id,
            work_unit_id, work_unit_version, parent_execution_id, created_at, updated_at
         ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 1, ?, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&work_unit_id)
    .bind(&parent_execution_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect_err("Task pause blocks every parent-bound WorkUnit admission");
    assert!(error.to_string().contains("FORGE_WU_ADMISSION_TASK_PAUSED"));
}

#[tokio::test]
async fn stale_interrupted_allocation_does_not_reserve_fresh_admission() {
    let db = sqlite_db().await;
    let (project_id, repo_id, agent_id) = seed_project_repo_agent(&db).await;
    let task_id = seed_task(
        &db,
        &project_id,
        &repo_id,
        Some(&agent_id),
        "in_progress".to_owned(),
        "Concurrency guard",
    )
    .await;
    sqlx::query("UPDATE agent_identity SET max_concurrent_tasks = 10 WHERE id = ?")
        .bind(&agent_id)
        .execute(db.pool())
        .await
        .expect("agent capacity widened for fixture");
    let now = now_rfc3339();
    let mut work_unit_ids = Vec::new();
    for index in 0..5 {
        let work_unit_id = new_uuid_v4();
        sqlx::query(
            "INSERT INTO work_unit (
                id, task_id, title, scope, status, role,
                assigned_actor_kind, assigned_actor_id, requires_integration,
                created_by_kind, created_by_id, version, created_at, updated_at
             ) VALUES (?, ?, ?, ?, 'open', 'implementer', 'agent', ?, 0,
                       'agent', ?, 1, ?, ?)",
        )
        .bind(&work_unit_id)
        .bind(&task_id)
        .bind(format!("Guard unit {index}"))
        .bind(format!("scope {index}"))
        .bind(&agent_id)
        .bind(&agent_id)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("WorkUnit fixture");
        work_unit_ids.push(work_unit_id);
    }
    let parent_execution_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, status, actor_kind, actor_id,
            work_unit_id, work_unit_version, created_at, updated_at
         ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 1, ?, ?)",
    )
    .bind(&parent_execution_id)
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&work_unit_ids[4])
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("parent Execution is admitted before reaching the cap");
    sqlx::query(
        "UPDATE execution
         SET status = 'cancelled', stop_reason = 'agent_timeout',
             stopped_by = 'system:recovery', resume_policy = 'manual',
             stopped_at = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(&now)
    .bind(&now)
    .bind(&parent_execution_id)
    .execute(db.pool())
    .await
    .expect("parent is marked for exact Human-directed recovery");
    assert!(
        ExecutionRepo::list_work_unit_recovery_required_candidates(&db)
            .await
            .expect("recovery-required candidates list")
            .iter()
            .any(|candidate| candidate.id == parent_execution_id)
    );

    let preempting_attempt = sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, status, actor_kind, actor_id,
            work_unit_id, work_unit_version, created_at, updated_at
         ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 1, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&work_unit_ids[4])
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect_err("fresh parentless work cannot replace an exact interrupted candidate");
    assert!(preempting_attempt
        .to_string()
        .contains("FORGE_WU_ADMISSION_RECOVERY_PENDING"));

    sqlx::query("UPDATE work_unit SET version = version + 1 WHERE id = ?")
        .bind(&work_unit_ids[4])
        .execute(db.pool())
        .await
        .expect("advance allocation revision");
    assert!(
        ExecutionRepo::list_work_unit_recovery_required_candidates(&db)
            .await
            .expect("current recovery candidates")
            .is_empty()
    );
    sqlx::query(
        "UPDATE execution SET resume_policy = 'auto', stop_reason = 'crash_recovery' WHERE id = ?",
    )
    .bind(&parent_execution_id)
    .execute(db.pool())
    .await
    .expect("Auto recovery policy");
    assert!(ExecutionRepo::list_work_unit_auto_recovery_candidates(&db)
        .await
        .expect("current Auto candidates")
        .is_empty());
    sqlx::query(
        "INSERT INTO execution (
            id, task_id, agent_id, role, status, actor_kind, actor_id,
            work_unit_id, work_unit_version, created_at, updated_at
         ) VALUES (?, ?, ?, 'implementer', 'running', 'agent', ?, ?, 2, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(&task_id)
    .bind(&agent_id)
    .bind(&agent_id)
    .bind(&work_unit_ids[4])
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("fresh exact allocation is no longer blocked by stale recovery");
}

mod multirepo_m3;
mod multirepo_v187;
mod review_ranges;
mod v171_v174;
mod v173;
mod v175;
mod v177;
mod v178;
mod v180;

async fn multirepo_seed_repo(db: &SqliteDb, project_id: &str, name: &str) -> String {
    let now = now_rfc3339();
    let repo_id = new_uuid_v4();
    RepoRepo::create(
        db,
        CreateRepo {
            id: repo_id.clone(),
            project_id: project_id.to_owned(),
            name: name.to_owned(),
            remote_url: format!("https://example.com/{name}.git"),
            local_path: None,
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("repository creates");
    repo_id
}

async fn multirepo_seed_task(
    db: &SqliteDb,
    project_id: &str,
    primary_repo_id: &str,
    repositories: Vec<crate::TaskRepositoryWrite>,
) -> String {
    let now = now_rfc3339();
    let task_id = new_uuid_v4();
    TaskRepo::create(
        db,
        CreateTask {
            id: task_id.clone(),
            project_id: project_id.to_owned(),
            repo_id: Some(primary_repo_id.to_owned()),
            repositories,
            parent_task_id: None,
            title: "Multirepo test Task".to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("Task creates");
    task_id
}

#[tokio::test]
async fn multirepo_task_backfills_primary_and_preserves_repo_less_tasks() {
    let migrations = tempfile::tempdir().expect("migration temp directory");
    copy_migrations_through(180, migrations.path());
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations_from(&pool, migrations.path())
        .await
        .expect("migrations through V180 run");
    let db = SqliteDb::new(pool.clone());

    let project_id = seed_project(&db, "M1 backfill", None).await;
    let repo_id = multirepo_seed_repo(&db, &project_id, "backfill-primary").await;
    let now = now_rfc3339();
    let primary_task_id = new_uuid_v4();
    TaskRepo::create(
        &db,
        CreateTask {
            id: primary_task_id.clone(),
            project_id: project_id.clone(),
            repo_id: Some(repo_id.clone()),
            repositories: Vec::new(),
            parent_task_id: None,
            title: "Historical repo-backed Task".to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("historical repo-backed Task creates");
    let repo_less_task_id = new_uuid_v4();
    TaskRepo::create(
        &db,
        CreateTask {
            id: repo_less_task_id.clone(),
            project_id,
            repo_id: None,
            repositories: Vec::new(),
            parent_task_id: None,
            title: "Historical repo-less Task".to_owned(),
            description: None,
            lifecycle_state: crate::TaskLifecycleState::Ready,
            is_automation: false,
            priority: 0,
            subtask_order: None,
            merge_config: None,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("historical repo-less Task creates");

    let migration = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("migrations/V181__multirepo_task_repositories.sql");
    fs::copy(
        &migration,
        migrations
            .path()
            .join("V181__multirepo_task_repositories.sql"),
    )
    .expect("V181 migration copies into the fixture");
    run_migrations_from(&pool, migrations.path())
        .await
        .expect("V181 migration runs");

    let primary_rows = TaskRepo::list_repositories(&db, &primary_task_id)
        .await
        .expect("primary associations load");
    assert_eq!(primary_rows.len(), 1);
    assert_eq!(primary_rows[0].repo_id, repo_id);
    assert_eq!(primary_rows[0].role, crate::TaskRepositoryRole::Primary);
    assert_eq!(primary_rows[0].position, 0);
    assert!(TaskRepo::list_repositories(&db, &repo_less_task_id)
        .await
        .expect("repo-less associations load")
        .is_empty());
    assert_eq!(
        TaskRepo::get_by_id(&db, &repo_less_task_id, false)
            .await
            .expect("repo-less Task loads")
            .expect("repo-less Task exists")
            .repo_id,
        None
    );
}

#[tokio::test]
async fn multirepo_task_primary_mirror_tracks_association_changes() {
    let db = sqlite_db().await;
    let project_id = seed_project(&db, "M1 mirror", None).await;
    let primary_repo_id = multirepo_seed_repo(&db, &project_id, "mirror-primary").await;
    let affected_repo_id = multirepo_seed_repo(&db, &project_id, "mirror-affected").await;
    let context_repo_id = multirepo_seed_repo(&db, &project_id, "mirror-context").await;
    let task_id = multirepo_seed_task(
        &db,
        &project_id,
        &primary_repo_id,
        vec![
            crate::TaskRepositoryWrite {
                repo_id: primary_repo_id.clone(),
                role: crate::TaskRepositoryRole::Primary,
            },
            crate::TaskRepositoryWrite {
                repo_id: affected_repo_id.clone(),
                role: crate::TaskRepositoryRole::Affected,
            },
            crate::TaskRepositoryWrite {
                repo_id: context_repo_id.clone(),
                role: crate::TaskRepositoryRole::Context,
            },
        ],
    )
    .await;

    let replacement = vec![
        crate::TaskRepositoryWrite {
            repo_id: affected_repo_id.clone(),
            role: crate::TaskRepositoryRole::Primary,
        },
        crate::TaskRepositoryWrite {
            repo_id: primary_repo_id.clone(),
            role: crate::TaskRepositoryRole::Affected,
        },
        crate::TaskRepositoryWrite {
            repo_id: context_repo_id.clone(),
            role: crate::TaskRepositoryRole::Context,
        },
    ];
    let task = replace_test_task_repositories(&db, &task_id, &replacement).await;
    assert_eq!(task.repo_id.as_deref(), Some(affected_repo_id.as_str()));
    assert_eq!(task.version, 2);

    let rows = TaskRepo::list_repositories(&db, &task_id)
        .await
        .expect("updated associations load");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].repo_id, affected_repo_id);
    assert_eq!(rows[0].role, crate::TaskRepositoryRole::Primary);
    assert_eq!(rows[0].position, 0);
    assert_eq!(rows[1].repo_id, primary_repo_id);
    assert_eq!(rows[1].role, crate::TaskRepositoryRole::Affected);
    assert_eq!(rows[1].position, 1);
    assert_eq!(rows[2].repo_id, context_repo_id);
    assert_eq!(rows[2].role, crate::TaskRepositoryRole::Context);
    assert_eq!(rows[2].position, 2);

    let task = replace_test_task_repositories(&db, &task_id, &[]).await;
    assert_eq!(task.repo_id, None);
    assert!(TaskRepo::list_repositories(&db, &task_id)
        .await
        .expect("cleared associations load")
        .is_empty());
    let historical_catalog_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT repo_id, role FROM task_repository WHERE task_id = ? ORDER BY repo_id",
    )
    .bind(&task_id)
    .fetch_all(db.pool())
    .await
    .expect("historical repository catalog rows remain");
    assert_eq!(historical_catalog_rows.len(), 3);
    assert!(historical_catalog_rows
        .iter()
        .all(|(_, role)| role == "context"));
}

#[tokio::test]
async fn multirepo_lifecycle_replan_revision_and_new_pins_preserve_history() {
    let db = sqlite_db().await;
    let project_id = seed_project(&db, "M3b replan revisions", None).await;
    let primary_repo_id = multirepo_seed_repo(&db, &project_id, "replan-primary").await;
    let removed_repo_id = multirepo_seed_repo(&db, &project_id, "replan-removed").await;
    let added_repo_id = multirepo_seed_repo(&db, &project_id, "replan-added").await;
    let task_id = multirepo_seed_task(
        &db,
        &project_id,
        &primary_repo_id,
        vec![
            crate::TaskRepositoryWrite {
                repo_id: primary_repo_id.clone(),
                role: crate::TaskRepositoryRole::Primary,
            },
            crate::TaskRepositoryWrite {
                repo_id: removed_repo_id.clone(),
                role: crate::TaskRepositoryRole::Affected,
            },
        ],
    )
    .await;
    let base = TaskRepositorySetRepo::get_current(&db, &task_id)
        .await
        .expect("base repository revision loads")
        .expect("Task has a repository revision");
    let agent_id = seed_agent(&db, "M3b pin fixture", "global", None).await;
    let old_work_unit_id =
        insert_test_work_unit(&db, &task_id, &agent_id, "implementer", false, None).await;
    sqlx::query("UPDATE work_unit SET status = 'completed' WHERE id = ?")
        .bind(&old_work_unit_id)
        .execute(db.pool())
        .await
        .expect("historical WorkUnit completes before the replan");

    let revision = TaskRepositorySetRepo::create_revision(
        &db,
        crate::CreateTaskRepositorySetRevision {
            task_id: task_id.clone(),
            expected_current_revision: base.revision,
            expected_current_digest: base.digest.clone(),
            repositories: vec![
                crate::TaskRepositoryWrite {
                    repo_id: primary_repo_id.clone(),
                    role: crate::TaskRepositoryRole::Primary,
                },
                crate::TaskRepositoryWrite {
                    repo_id: added_repo_id.clone(),
                    role: crate::TaskRepositoryRole::Affected,
                },
            ],
            source_kind: "coordinator_replan".to_owned(),
            source_ref: Some("replan-1".to_owned()),
            decision_id: None,
            human_decision_request_id: None,
            force_new_revision: true,
            created_at: now_rfc3339(),
        },
    )
    .await
    .expect("new repository revision is written");
    assert_eq!(revision.revision, base.revision + 1);
    assert_eq!(revision.repositories.len(), 2);

    let new_work_unit_id =
        insert_test_work_unit(&db, &task_id, &agent_id, "implementer", false, None).await;
    let old_pin: i64 = sqlx::query_scalar(
        "SELECT revision FROM work_unit_repository_set_revision WHERE work_unit_id = ?",
    )
    .bind(&old_work_unit_id)
    .fetch_one(db.pool())
    .await
    .expect("historical WorkUnit pin remains");
    let new_pin: i64 = sqlx::query_scalar(
        "SELECT revision FROM work_unit_repository_set_revision WHERE work_unit_id = ?",
    )
    .bind(&new_work_unit_id)
    .fetch_one(db.pool())
    .await
    .expect("new WorkUnit pins current revision");
    assert_eq!(old_pin, base.revision);
    assert_eq!(new_pin, revision.revision);

    let historical = TaskRepositorySetRepo::get_revision(&db, &task_id, base.revision)
        .await
        .expect("historical revision loads")
        .expect("historical revision remains");
    assert_eq!(historical.digest, base.digest);
    assert_eq!(historical.repositories, base.repositories);
    assert_eq!(
        TaskRepo::list_repositories(&db, &task_id)
            .await
            .expect("current repository scope loads")
            .iter()
            .map(|repository| repository.repo_id.as_str())
            .collect::<Vec<_>>(),
        vec![primary_repo_id.as_str(), added_repo_id.as_str()]
    );
    let retired_role: String =
        sqlx::query_scalar("SELECT role FROM task_repository WHERE task_id = ? AND repo_id = ?")
            .bind(&task_id)
            .bind(&removed_repo_id)
            .fetch_one(db.pool())
            .await
            .expect("catalog row for historical references remains");
    assert_eq!(retired_role, "context");
}

#[tokio::test]
async fn multirepo_task_rejects_cross_project_and_duplicate_repository_roles() {
    let db = sqlite_db().await;
    let project_id = seed_project(&db, "M1 repository owner", None).await;
    let other_project_id = seed_project(&db, "M1 other project", None).await;
    let primary_repo_id = multirepo_seed_repo(&db, &project_id, "owned-primary").await;
    let affected_repo_id = multirepo_seed_repo(&db, &project_id, "owned-affected").await;
    let foreign_repo_id = multirepo_seed_repo(&db, &other_project_id, "foreign-repo").await;
    let task_id = multirepo_seed_task(
        &db,
        &project_id,
        &primary_repo_id,
        vec![crate::TaskRepositoryWrite {
            repo_id: primary_repo_id.clone(),
            role: crate::TaskRepositoryRole::Primary,
        }],
    )
    .await;
    let now = now_rfc3339();

    let cross_project = sqlx::query(
        "INSERT INTO task_repository(task_id, repo_id, role, position, created_at)
         VALUES (?, ?, 'context', 1, ?)",
    )
    .bind(&task_id)
    .bind(&foreign_repo_id)
    .bind(&now)
    .execute(db.pool())
    .await;
    assert!(cross_project.is_err(), "cross-Project repo is rejected");

    sqlx::query(
        "INSERT INTO task_repository(task_id, repo_id, role, position, created_at)
         VALUES (?, ?, 'affected', 1, ?)",
    )
    .bind(&task_id)
    .bind(&affected_repo_id)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("first same-Project association inserts");
    let duplicate_repository = sqlx::query(
        "INSERT INTO task_repository(task_id, repo_id, role, position, created_at)
         VALUES (?, ?, 'context', 2, ?)",
    )
    .bind(&task_id)
    .bind(&affected_repo_id)
    .bind(&now)
    .execute(db.pool())
    .await;
    assert!(
        duplicate_repository.is_err(),
        "one Task/repository pair cannot have duplicate roles"
    );

    let project = ProjectRepo::get_by_id(&db, &project_id)
        .await
        .expect("Project loads")
        .expect("Project exists");
    let invalid_primary = ProjectRepo::update_at_version(
        &db,
        UpdateProject {
            id: project_id.clone(),
            name: None,
            settings: None,
            primary_repo_id: Some(Some(foreign_repo_id)),
            paused_at: None,
            updated_at: now,
        },
        project.version,
        None,
        None,
    )
    .await
    .expect_err("cross-Project Project primary is rejected");
    assert!(matches!(
        invalid_primary,
        DbError::Check(message) if message == "project.primary_repo_not_in_project"
    ));
    let unchanged = ProjectRepo::get_by_id(&db, &project_id)
        .await
        .expect("Project reloads")
        .expect("Project still exists");
    assert_eq!(unchanged.version, project.version);
    assert_eq!(unchanged.primary_repo_id, None);
}

#[tokio::test]
async fn execution_task_history_pagination_uses_order_index() {
    let db = sqlite_db().await;
    for direction in ["DESC", "ASC"] {
        let sql = format!(
            "EXPLAIN QUERY PLAN SELECT * FROM execution WHERE task_id = ? ORDER BY created_at {direction}, id {direction} LIMIT 101 OFFSET 0"
        );
        let plan = sqlx::query(&sql)
            .bind("history-task")
            .fetch_all(db.pool())
            .await
            .unwrap();
        let details: Vec<String> = plan.iter().map(|row| row.get("detail")).collect();
        assert!(
            details
                .iter()
                .any(|detail| detail.contains("idx_execution_task_created_id")),
            "{details:?}"
        );
        assert!(
            !details.iter().any(|detail| detail.contains("TEMP B-TREE")),
            "{details:?}"
        );
    }
}
