//! V187 WorkUnit integration parent admission.
//!
//! A WorkUnit that selects only a non-primary writable repository completes an
//! Execution with no scalar Workspace/SHA. The exact repository result is the
//! source binding. V091 admitted only the scalar Execution fields, so the
//! normal `POST /work-units/{id}/integrations` path failed its check constraint
//! before any integration row existed. These tests keep the scalar single-repo
//! behavior and pin the exact repository-result fallback boundaries.

use super::{
    copy_migrations_through, create_test_work_unit_workspace, insert_legacy_completed_execution,
    insert_test_work_unit, seed_multirepo_fixture, sqlite_db,
};
use crate::{
    create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations_from, CreateWorkspace,
    CreateWorkspaceGroup, ExecutionRepo, ExecutionRepositoryResult, SqliteDb, WorkspaceRepo,
    WorkspaceStatus,
};
use sqlx::{Row, SqlitePool};
use std::path::{Path, PathBuf};

const AFFECTED_SOURCE_SHA: &str = "affected-head";
const AFFECTED_TARGET_BASE: &str = "affected-target-base";
const PRIMARY_SOURCE_SHA: &str = "primary-head";

struct NonPrimaryFixture {
    task_id: String,
    affected_repo_id: String,
    work_unit_id: String,
    work_unit_workspace_id: String,
    work_unit_workspace_branch: String,
    integration_workspace_id: String,
    integration_workspace_branch: String,
    primary_integration_workspace_id: String,
    primary_integration_workspace_branch: String,
    execution_id: String,
    repository_set_revision: i64,
}

fn latest_migrations() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations")
}

async fn pool_through_v186() -> SqlitePool {
    let migrations = tempfile::tempdir().expect("migration directory creates");
    copy_migrations_through(186, migrations.path());
    let pool = create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    run_migrations_from(&pool, migrations.path())
        .await
        .expect("migrations through V186 run");
    pool
}

/// A WorkUnit that selected only the affected repository. Its completed
/// Execution has NULL scalar `workspace_id` and `after_sha`, while the exact
/// `execution_repository_result` carries the affected Workspace and SHA.
async fn non_primary_fixture(db: &SqliteDb) -> NonPrimaryFixture {
    let fixture = seed_multirepo_fixture(db, false).await;
    let now = now_rfc3339();
    let work_unit_id = insert_test_work_unit(
        db,
        &fixture.task_id,
        &fixture.agent_id,
        "implementer",
        true,
        Some(&fixture.agent_id),
    )
    .await;
    sqlx::query(
        "INSERT INTO work_unit_repository (work_unit_id, task_id, repo_id, created_at)
         VALUES (?, ?, ?, ?)",
    )
    .bind(&work_unit_id)
    .bind(&fixture.task_id)
    .bind(&fixture.affected_repo_id)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("WorkUnit selects the non-primary affected repository");

    let group = WorkspaceRepo::create_group_for_work_unit(
        db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.clone(),
            root_path: format!("/tmp/forge-v187-groups/{work_unit_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("WorkUnit WorkspaceGroup creates");
    let work_unit_workspace_id = create_test_work_unit_workspace(
        db,
        &fixture.task_id,
        &work_unit_id,
        &group.id,
        &fixture.affected_repo_id,
        "affected-base",
    )
    .await;
    let work_unit_workspace_branch = format!("agent/{}-{}", fixture.task_id, work_unit_id);
    let repository_set_revision: i64 = sqlx::query_scalar(
        "SELECT revision FROM work_unit_repository_set_revision
         WHERE work_unit_id = ? AND task_id = ?",
    )
    .bind(&work_unit_id)
    .bind(&fixture.task_id)
    .fetch_one(db.pool())
    .await
    .expect("WorkUnit repository-set pin loads");

    let execution_id = insert_legacy_completed_execution(db, &fixture.task_id, None).await;
    sqlx::query("UPDATE execution SET work_unit_id = ?, work_unit_version = 1 WHERE id = ?")
        .bind(&work_unit_id)
        .bind(&execution_id)
        .execute(db.pool())
        .await
        .expect("completed Execution binds to the selected WorkUnit revision");
    let scalar_binding: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT workspace_id, after_sha FROM execution WHERE id = ?")
            .bind(&execution_id)
            .fetch_one(db.pool())
            .await
            .expect("scalar Execution binding reads");
    assert_eq!(
        scalar_binding,
        (None, None),
        "the non-primary Execution keeps no scalar Workspace or result SHA"
    );
    ExecutionRepo::record_repository_results(
        db,
        &execution_id,
        &[ExecutionRepositoryResult {
            execution_id: execution_id.clone(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.affected_repo_id.clone(),
            workspace_id: work_unit_workspace_id.clone(),
            before_sha: Some("affected-base".to_owned()),
            after_sha: Some(AFFECTED_SOURCE_SHA.to_owned()),
            snapshot_digest: None,
            created_at: now.clone(),
        }],
    )
    .await
    .expect("exact non-primary repository result records");
    sqlx::query(
        "UPDATE work_unit SET status = 'completed', version = version + 1, updated_at = ?
         WHERE id = ? AND version = 1",
    )
    .bind(&now)
    .bind(&work_unit_id)
    .execute(db.pool())
    .await
    .expect("WorkUnit completion accepts the exact non-primary result");

    let integration = WorkspaceRepo::create(
        db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.affected_repo_id.clone(),
            worktree_path: format!("/tmp/forge-v187-integration/{}", fixture.task_id),
            branch: "integration/affected".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some(AFFECTED_TARGET_BASE.to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("affected integration Workspace creates");
    let primary_integration = WorkspaceRepo::create(
        db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.primary_repo_id.clone(),
            worktree_path: format!("/tmp/forge-v187-primary-integration/{}", fixture.task_id),
            branch: "integration/primary".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("primary-target-base".to_owned()),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("primary integration Workspace creates for the wrong-target case");

    NonPrimaryFixture {
        task_id: fixture.task_id,
        affected_repo_id: fixture.affected_repo_id,
        work_unit_id,
        work_unit_workspace_id,
        work_unit_workspace_branch,
        integration_workspace_id: integration.id,
        integration_workspace_branch: integration.branch,
        primary_integration_workspace_id: primary_integration.id,
        primary_integration_workspace_branch: primary_integration.branch,
        execution_id,
        repository_set_revision,
    }
}

/// The same parent-row INSERT that `WorkUnitRepo::begin_integration` executes
/// for `POST /work-units/{id}/integrations`.
#[allow(clippy::too_many_arguments)]
async fn insert_parent(
    db: &SqliteDb,
    fixture: &NonPrimaryFixture,
    parent_id: &str,
    source_workspace_id: &str,
    source_branch: &str,
    source_sha: &str,
    target_workspace_id: &str,
    target_branch: &str,
) -> Result<(), sqlx::Error> {
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO work_unit_integration (
             id, task_id, work_unit_id, execution_id, source_workspace_id,
             source_branch, source_sha, target_workspace_id, target_branch,
             target_before_sha, operation_idempotency_key, outcome, version,
             started_at, finished_at, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'running', 1, ?, NULL, ?, ?)",
    )
    .bind(parent_id)
    .bind(&fixture.task_id)
    .bind(&fixture.work_unit_id)
    .bind(&fixture.execution_id)
    .bind(source_workspace_id)
    .bind(source_branch)
    .bind(source_sha)
    .bind(target_workspace_id)
    .bind(target_branch)
    .bind(AFFECTED_TARGET_BASE)
    .bind(parent_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .map(|_| ())
}

async fn insert_child(
    db: &SqliteDb,
    fixture: &NonPrimaryFixture,
    parent_id: &str,
) -> Result<(), sqlx::Error> {
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO work_unit_repository_integration (
             id, work_unit_integration_id, task_id, work_unit_id, execution_id,
             repository_set_revision, repo_id, source_workspace_id, source_branch,
             source_sha, target_workspace_id, target_branch, target_before_sha,
             target_after_sha, outcome, started_at, finished_at, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, 'running', ?, NULL, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(parent_id)
    .bind(&fixture.task_id)
    .bind(&fixture.work_unit_id)
    .bind(&fixture.execution_id)
    .bind(fixture.repository_set_revision)
    .bind(&fixture.affected_repo_id)
    .bind(&fixture.work_unit_workspace_id)
    .bind(&fixture.work_unit_workspace_branch)
    .bind(AFFECTED_SOURCE_SHA)
    .bind(&fixture.integration_workspace_id)
    .bind(&fixture.integration_workspace_branch)
    .bind(AFFECTED_TARGET_BASE)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .map(|_| ())
}

fn assert_binding_rejected(result: Result<(), sqlx::Error>, case: &str) {
    match result {
        Err(sqlx::Error::Database(error)) => assert!(
            error
                .message()
                .contains("WorkUnit integration source or target binding is invalid"),
            "{case} must be rejected by the WorkUnit integration admission guard: {error}"
        ),
        Err(error) => panic!("{case} must fail its check constraint, got {error}"),
        Ok(()) => panic!("{case} must be rejected"),
    }
}

#[tokio::test]
async fn v187_non_primary_repository_result_admits_integration_parent() {
    let pool = pool_through_v186().await;
    let db = SqliteDb::new(pool.clone());
    let fixture = non_primary_fixture(&db).await;
    let v186_parent_id = new_uuid_v4();

    let at_v186 = insert_parent(
        &db,
        &fixture,
        &v186_parent_id,
        &fixture.work_unit_workspace_id,
        &fixture.work_unit_workspace_branch,
        AFFECTED_SOURCE_SHA,
        &fixture.integration_workspace_id,
        &fixture.integration_workspace_branch,
    )
    .await;
    assert_binding_rejected(at_v186, "the exact non-primary repository result at V186");
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM work_unit_integration WHERE task_id = ?")
            .bind(&fixture.task_id)
            .fetch_one(&pool)
            .await
            .expect("pre-fix integration count reads");
    assert_eq!(rows, 0, "the rejected insert persists no integration row");

    run_migrations_from(&pool, latest_migrations())
        .await
        .expect("V187 applies");
    let parent_id = new_uuid_v4();

    // The fallback is limited to the exact source Workspace, repository, and
    // SHA. Nothing else may substitute for the missing scalar binding.
    assert_binding_rejected(
        insert_parent(
            &db,
            &fixture,
            &new_uuid_v4(),
            &fixture.work_unit_workspace_id,
            &fixture.work_unit_workspace_branch,
            "wrong-source-sha",
            &fixture.integration_workspace_id,
            &fixture.integration_workspace_branch,
        )
        .await,
        "a source SHA that is not the persisted repository result",
    );
    assert_binding_rejected(
        insert_parent(
            &db,
            &fixture,
            &new_uuid_v4(),
            &fixture.integration_workspace_id,
            &fixture.integration_workspace_branch,
            AFFECTED_SOURCE_SHA,
            &fixture.integration_workspace_id,
            &fixture.integration_workspace_branch,
        )
        .await,
        "an integration Workspace used as the source",
    );
    assert_binding_rejected(
        insert_parent(
            &db,
            &fixture,
            &new_uuid_v4(),
            &fixture.work_unit_workspace_id,
            &fixture.work_unit_workspace_branch,
            AFFECTED_SOURCE_SHA,
            &fixture.work_unit_workspace_id,
            &fixture.work_unit_workspace_branch,
        )
        .await,
        "a WorkUnit Workspace used as the integration target",
    );
    assert_binding_rejected(
        insert_parent(
            &db,
            &fixture,
            &new_uuid_v4(),
            &fixture.work_unit_workspace_id,
            &fixture.work_unit_workspace_branch,
            AFFECTED_SOURCE_SHA,
            &fixture.primary_integration_workspace_id,
            &fixture.primary_integration_workspace_branch,
        )
        .await,
        "an integration target in another repository",
    );

    insert_parent(
        &db,
        &fixture,
        &parent_id,
        &fixture.work_unit_workspace_id,
        &fixture.work_unit_workspace_branch,
        AFFECTED_SOURCE_SHA,
        &fixture.integration_workspace_id,
        &fixture.integration_workspace_branch,
    )
    .await
    .expect("V187 admits the exact non-primary repository result");
    let parent = sqlx::query(
        "SELECT source_workspace_id, source_sha, target_workspace_id, execution_id
         FROM work_unit_integration WHERE id = ?",
    )
    .bind(&parent_id)
    .fetch_one(&pool)
    .await
    .expect("admitted parent integration loads");
    assert_eq!(
        parent
            .try_get::<String, _>("source_workspace_id")
            .expect("source workspace"),
        fixture.work_unit_workspace_id
    );
    assert_eq!(
        parent
            .try_get::<String, _>("source_sha")
            .expect("source SHA"),
        AFFECTED_SOURCE_SHA
    );
    assert_eq!(
        parent
            .try_get::<String, _>("target_workspace_id")
            .expect("target workspace"),
        fixture.integration_workspace_id
    );
    assert_eq!(
        parent
            .try_get::<String, _>("execution_id")
            .expect("execution"),
        fixture.execution_id
    );

    insert_child(&db, &fixture, &parent_id)
        .await
        .expect("the exact repository child integration still binds the same result");
}

#[tokio::test]
async fn v187_preserves_scalar_single_repository_integration_binding() {
    let db = sqlite_db().await;
    let fixture = seed_multirepo_fixture(&db, false).await;
    let now = now_rfc3339();
    let work_unit_id = insert_test_work_unit(
        &db,
        &fixture.task_id,
        &fixture.agent_id,
        "implementer",
        true,
        Some(&fixture.agent_id),
    )
    .await;
    sqlx::query(
        "INSERT INTO work_unit_repository (work_unit_id, task_id, repo_id, created_at)
         VALUES (?, ?, ?, ?)",
    )
    .bind(&work_unit_id)
    .bind(&fixture.task_id)
    .bind(&fixture.primary_repo_id)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("WorkUnit selects only the primary repository");
    let group = WorkspaceRepo::create_group_for_work_unit(
        &db,
        CreateWorkspaceGroup {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            work_unit_id: work_unit_id.clone(),
            root_path: format!("/tmp/forge-v187-scalar-groups/{work_unit_id}"),
            created_at: now.clone(),
        },
    )
    .await
    .expect("scalar WorkUnit WorkspaceGroup creates");
    let work_unit_workspace_id = create_test_work_unit_workspace(
        &db,
        &fixture.task_id,
        &work_unit_id,
        &group.id,
        &fixture.primary_repo_id,
        "primary-base",
    )
    .await;
    let work_unit_workspace_branch = format!("agent/{}-{}", fixture.task_id, work_unit_id);

    // The historical 0.9.1 representation: the completed Execution carries the
    // source Workspace and SHA itself.
    let execution_id =
        insert_legacy_completed_execution(&db, &fixture.task_id, Some(&work_unit_workspace_id))
            .await;
    sqlx::query("UPDATE execution SET after_sha = ? WHERE id = ?")
        .bind(PRIMARY_SOURCE_SHA)
        .bind(&execution_id)
        .execute(db.pool())
        .await
        .expect("scalar result SHA records");
    sqlx::query("UPDATE execution SET work_unit_id = ?, work_unit_version = 1 WHERE id = ?")
        .bind(&work_unit_id)
        .bind(&execution_id)
        .execute(db.pool())
        .await
        .expect("scalar completed Execution binds to the WorkUnit revision");
    sqlx::query(
        "UPDATE work_unit SET status = 'completed', version = version + 1, updated_at = ?
         WHERE id = ? AND version = 1",
    )
    .bind(&now)
    .bind(&work_unit_id)
    .execute(db.pool())
    .await
    .expect("scalar WorkUnit completion accepts the legacy repository result");

    let integration = WorkspaceRepo::create(
        &db,
        CreateWorkspace {
            id: new_uuid_v4(),
            task_id: fixture.task_id.clone(),
            repo_id: fixture.primary_repo_id.clone(),
            worktree_path: format!("/tmp/forge-v187-scalar-integration/{}", fixture.task_id),
            branch: "integration/primary".to_owned(),
            status: WorkspaceStatus::Ready,
            before_sha: Some("primary-target-base".to_owned()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("scalar primary integration Workspace creates");

    let parent_id = new_uuid_v4();
    sqlx::query(
        "INSERT INTO work_unit_integration (
             id, task_id, work_unit_id, execution_id, source_workspace_id,
             source_branch, source_sha, target_workspace_id, target_branch,
             target_before_sha, operation_idempotency_key, outcome, version,
             started_at, finished_at, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'running', 1, ?, NULL, ?, ?)",
    )
    .bind(&parent_id)
    .bind(&fixture.task_id)
    .bind(&work_unit_id)
    .bind(&execution_id)
    .bind(&work_unit_workspace_id)
    .bind(&work_unit_workspace_branch)
    .bind(PRIMARY_SOURCE_SHA)
    .bind(&integration.id)
    .bind(&integration.branch)
    .bind("primary-target-base")
    .bind(&parent_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .expect("the historical scalar Execution binding remains admissible");

    let stored_execution: (String, String) =
        sqlx::query_as("SELECT workspace_id, after_sha FROM execution WHERE id = ?")
            .bind(&execution_id)
            .fetch_one(db.pool())
            .await
            .expect("scalar execution remains readable");
    assert_eq!(stored_execution.0, work_unit_workspace_id);
    assert_eq!(stored_execution.1, PRIMARY_SOURCE_SHA);
    let parents: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM work_unit_integration WHERE id = ?")
            .bind(&parent_id)
            .fetch_one(db.pool())
            .await
            .expect("scalar parent integration count reads");
    assert_eq!(parents, 1);
}
