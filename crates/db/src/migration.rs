use crate::{now_rfc3339, DbError, Result};
use include_dir::{include_dir, Dir};
use sqlx::SqlitePool;
use std::{
    fs,
    path::{Path, PathBuf},
};

// V199 adds Project autonomy defaults; V200 preserves exact saved-triage retries.
// Embed every migration .sql file into the binary at compile time so a released
// binary has no filesystem dependency on the source tree.
// Keep this module's source revisioned when adding a migration: include_dir's
// directory dependency is intentionally compile-time and older Cargo versions
// do not always notice a newly-created file under the directory (or a changed
// migration after the initial build). V095 adds orchestrator bootstrap and
// TaskRole policy snapshots; V096 guards typed-action effects; V097 commits the
// action receipt with each effect; V098 adds immutable Execution Artifact
// outputs/inputs and migrates verifiable legacy plan provenance; V099 adds
// Review Execution outputs, actor-free ValidationRuns, and exact Evidence;
// V100 adds aggregate Task lifecycle and deterministic Gate records; V101 adds
// immutable retry receipts over exact failure facts; V102 adds TaskRole Gate
// revision events and permits receipt removal only in guarded Project teardown;
// V103 prevents exhausted retry budgets from reopening runnable lifecycle states;
// V104 fences exact mutable Gate inputs at lifecycle and merge admission; V105
// permits rework only from a current exact retry receipt and fences replay
// after a later lifecycle transition; V108 separates WorkUnitIntegration and
// TaskMerge retry domains while retaining V101 merge_failed history; V109
// durably admits PullRequest TaskMerges before provider publication; V110
// authorizes exact, failure-kind-scoped retry exhaustion override epochs; V111
// allows independent exact overrides for every pending exhausted receipt;
// V112 freezes remote PR subjects and result authority; V113 separates PR
// admission provenance from historical provider outcomes; V114 preserves
// provider outcomes separately from integrity classification and archives
// terminal legacy PR history before a new modern admission; V115 repairs only
// the exact historical wrong-head retry that still owns the current lifecycle;
// V116 snapshots terminal modern PR history before reusing its current projection;
// V117 repairs V115 false-negatives only while the exact wrong rework transition
// remains current, regardless of unrelated later Task-scoped events. V118
// retires Main/Project Agent and Project OS authority without dropping history.
// V119 permits only exact FK ON DELETE SET NULL maintenance on retired rows;
// every other historical field remains immutable. V120 preserves the
// task-type-to-TaskRole mapping for interactive WorkspaceLease Executions;
// V121 stores self-contained immutable ProjectRelease snapshots and V122
// detaches their readers from Project OS tables and removes old release pins.
// V123 moves integration defaults to exact AgentRef/HumanRef storage and
// records invalid legacy values without inferring an Actor; V124 archives
// ambiguous Execution session projections and removes that compatibility field;
// V125 archives V081 planner rows and removes their obsolete schema; V126
// preserves native AgentSession rows as history and removes runtime storage;
// V127 archives the last singleton TaskRole projection rows and drops that
// compatibility table while actor deletion closes exact target memberships;
// V128 archives residual Task-level assignee projections and rebuilds Task
// without the singular columns while TaskRole/RoleMembership stays authoritative;
// V129 archives obsolete Task status/configuration and makes TaskLifecycle the
// sole state authority; V130 archives and removes workflow, transition-log,
// deferred-dispatch, and task-move projections; V131 archives legacy Review rows,
// removes their runtime table, and keeps detached V099 provenance ledgers;
// V132 archives Main/Project Agent, Agent Chat, memory, Attention, Genesis, and
// Project OS history before dropping those runtime tables and Project columns.
// V133 records exact follow-up request identities atomically with their child
// Execution so uncertain retries replay the same admitted child. V134 replaces
// the WorkUnit Execution admission trigger with distinct failure markers so
// late SQLite guard rejections retain their exact typed cause. V135 repairs the
// canonical Project owner membership representation without inventing owners
// for ownerless Projects. V136 adds Project TaskRole defaults; V137 temporarily
// records the compatibility access setting; V138 retires Task classification
// and per-Task access settings while keeping Task data and repository authority
// checks current.
// V157 advances rework review lines by their exact result across parallel reports.
// V168 preserves coordination requests and adds exact review-findings continuation sources.
// V169 makes Gate ReviewReport currentness use the exact formal_review capability snapshot.
// V170 lets formal_review Executions (only) bind to the Task integration workspace.
// V171 adds the versioned validation check catalog, queued check requests, and exact
// base-vs-candidate comparisons (baseline results live in the comparison, no workspace row).
// V172 rebuilds coordination requests once for every phase's kinds/origins and adds
// validation triage plus the hard-limited coordinator replan ledger.
// V173 adds the GitHub credential reference, the frozen PR feedback policy, the immutable external
// feedback ledger/set/triage, and PR external actions (applies by version, also after V174).
// V174 adds structured human decision requests and their exact resume continuation.
// V175 adds the non-destructive PR admission pause (pr_rework_supersession, additive
// remote_pr_admission columns, recreated V114/V116/V173 guards) and the per-item feedback
// dispositions, so external-feedback rework runs on the same Task and the same open PR.
// V177 lets a Proposal target a PR external action (human_approval for push_update/post_comment).
// V178 admits only unallocated external-feedback triage Executions on Merging Tasks.
// V179 preserves the exact PR rework lifecycle receipt when a superseded PR closes remotely.
// V180 adds the phase-3 fallback and micro-fix receipts (the frozen V176 block,
// renumbered because V177-V179 already exist).
// V181 adds Task repository scopes and explicit WorkUnit repository scopes.
// V182 adds the Task repository context snapshots and WorkUnit repository
// result requirements. V183 adds versioned Task repository sets, repository
// integration results, per-repository PR metadata, and exact merge batches.
// V184 adds the review-range model (policies, bases, ranges, checkpoints,
// reports, the finding ledger, coverage revisions). V185 adapts review
// independence, reviewer workspace, triage, coordination source, Proposal
// target, Gate input and merge-readiness authority to range review.
// V186 narrows the PR6 orchestrator action effect guard to effect-creation
// events so later Human events on an orchestrator-created entity are not
// revalidated against stale action authority.
// V187 admits a WorkUnit integration parent row from the exact persisted
// repository result when the completed Execution has no scalar Workspace/SHA,
// while preserving the historical scalar binding.
// V188 records immutable Human authorization bindings when an existing plan
// is explicitly executed after a compatible coordination authorization change.
// V189 records the exact current authorization, source, and terminal outcome
// of deterministic automatic local WorkUnit integration continuations, with
// successful receipts constrained to their exact successful parent.
// V190 enforces declared plan review checkpoints before dependent consumption,
// including successful unchanged results and current reviewed coverage.
// V191 adds immutable provenance for range-review corrections and admits their
// exact results through the existing automatic local-integration receipt.
// V192 records the one bounded repair for the historical range ReviewFindings
// prompt/schema mismatch. V193 closes the generic WorkUnit race with pending
// coordinator review triage. V194 adds mixed range triage holds, correction
// batches and their transactional authority/budget guards. V195 preserves the
// historical reviewed HEAD for exact Human correction batches. V196 records
// redundant range Human decision supersession. V197 widens only the range
// rework-round and correction-batch storage bound to the existing 1..1000
// per-Task budget range while preserving every row and current guard.
// V216 admits the exact policy-v4 rework receipt after merge readiness.
// V217 identifies untouched, independently fixed range corrections.
// V218 binds development evidence capture to one Human answer and provider Start.
// V219 separates local readiness, single issuance and sanitized evidence receipts.
// V220 scopes pinned checks to exact writable repositories and live authority.
static MIGRATIONS_DIR: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/migrations");

#[derive(Debug, Clone, PartialEq, Eq)]
struct Migration {
    version: i64,
    name: String,
    path: PathBuf,
}

pub async fn run_migrations(pool: &SqlitePool) -> Result<()> {
    ensure_migration_table(pool).await?;

    let mut migrations: Vec<(Migration, String)> = MIGRATIONS_DIR
        .files()
        .filter(|file| file.path().extension().and_then(|ext| ext.to_str()) == Some("sql"))
        .map(|file| {
            let migration = parse_migration_path(file.path().to_path_buf())?;
            let sql = file
                .contents_utf8()
                .ok_or_else(|| DbError::InvalidMigrationFilename {
                    path: file.path().to_path_buf(),
                })?
                .to_string();
            Ok::<_, DbError>((migration, sql))
        })
        .collect::<Result<_>>()?;

    migrations.sort_by_key(|(migration, _)| migration.version);

    for (migration, sql) in migrations {
        if is_applied(pool, migration.version).await? {
            continue;
        }
        apply_migration_sql(pool, &migration, &sql).await?;
    }

    Ok(())
}

pub async fn run_migrations_from(pool: &SqlitePool, migration_dir: impl AsRef<Path>) -> Result<()> {
    ensure_migration_table(pool).await?;

    let migrations = discover_migrations(migration_dir.as_ref())?;
    for migration in migrations {
        if is_applied(pool, migration.version).await? {
            continue;
        }
        apply_migration(pool, &migration).await?;
    }

    Ok(())
}

async fn ensure_migration_table(pool: &SqlitePool) -> Result<()> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS _migration (
            version     INTEGER PRIMARY KEY,
            name        TEXT NOT NULL,
            applied_at  TEXT NOT NULL
        )
        "#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn discover_migrations(migration_dir: &Path) -> Result<Vec<Migration>> {
    let entries = fs::read_dir(migration_dir).map_err(|source| DbError::ReadMigrationDir {
        path: migration_dir.to_path_buf(),
        source,
    })?;
    let mut migrations = Vec::new();

    for entry in entries {
        let path = entry
            .map_err(|source| DbError::ReadMigrationDir {
                path: migration_dir.to_path_buf(),
                source,
            })?
            .path();

        if path.extension().and_then(|extension| extension.to_str()) != Some("sql") {
            continue;
        }

        migrations.push(parse_migration_path(path)?);
    }

    migrations.sort_by_key(|migration| migration.version);
    Ok(migrations)
}

fn parse_migration_path(path: PathBuf) -> Result<Migration> {
    let filename = path
        .file_name()
        .and_then(|filename| filename.to_str())
        .ok_or_else(|| DbError::InvalidMigrationFilename { path: path.clone() })?;
    let stem = filename
        .strip_suffix(".sql")
        .ok_or_else(|| DbError::InvalidMigrationFilename { path: path.clone() })?;
    let (version_part, name) = stem
        .split_once("__")
        .ok_or_else(|| DbError::InvalidMigrationFilename { path: path.clone() })?;
    let version = version_part
        .strip_prefix('V')
        .ok_or_else(|| DbError::InvalidMigrationFilename { path: path.clone() })?
        .parse::<i64>()
        .map_err(|source| DbError::InvalidMigrationVersion {
            path: path.clone(),
            source,
        })?;

    Ok(Migration {
        version,
        name: name.to_owned(),
        path,
    })
}

async fn is_applied(pool: &SqlitePool, version: i64) -> Result<bool> {
    let applied = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM _migration WHERE version = ?")
        .bind(version)
        .fetch_one(pool)
        .await?;
    Ok(applied > 0)
}

async fn apply_migration(pool: &SqlitePool, migration: &Migration) -> Result<()> {
    let sql = fs::read_to_string(&migration.path).map_err(|source| DbError::ReadMigrationFile {
        path: migration.path.clone(),
        source,
    })?;
    apply_migration_sql(pool, migration, &sql).await
}

async fn apply_migration_sql(pool: &SqlitePool, migration: &Migration, sql: &str) -> Result<()> {
    if migration_requires_direct_connection(sql) {
        let mut connection = pool.acquire().await?;
        if let Err(error) = sqlx::raw_sql(sql).execute(&mut *connection).await {
            // Restore the connection if an explicit direct migration fails
            // while foreign keys are disabled or a transaction is open.
            let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
            let _ = sqlx::query("PRAGMA foreign_keys = ON")
                .execute(&mut *connection)
                .await;
            let _ = sqlx::query("PRAGMA legacy_alter_table = OFF")
                .execute(&mut *connection)
                .await;
            return Err(error.into());
        }
        let receipt_exists = sqlx::query_scalar::<_, i64>(
            "SELECT EXISTS(SELECT 1 FROM _migration WHERE version = ?)",
        )
        .bind(migration.version)
        .fetch_one(&mut *connection)
        .await?
            != 0;
        if !receipt_exists {
            sqlx::query("INSERT INTO _migration (version, name, applied_at) VALUES (?, ?, ?)")
                .bind(migration.version)
                .bind(&migration.name)
                .bind(now_rfc3339())
                .execute(&mut *connection)
                .await?;
        }
    } else {
        let mut transaction = pool.begin().await?;

        sqlx::raw_sql(sql).execute(&mut *transaction).await?;
        sqlx::query("INSERT INTO _migration (version, name, applied_at) VALUES (?, ?, ?)")
            .bind(migration.version)
            .bind(&migration.name)
            .bind(now_rfc3339())
            .execute(&mut *transaction)
            .await?;

        transaction.commit().await?;
    }

    Ok(())
}

fn migration_requires_direct_connection(sql: &str) -> bool {
    // SQLite ignores `PRAGMA foreign_keys = ...` inside an open transaction, so
    // migrations that rebuild referenced tables must run directly on a single
    // connection instead of inside the default transaction wrapper.
    sql.to_ascii_lowercase().contains("pragma foreign_keys")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_direct_migration_restores_pragmas_and_rolls_back_schema_and_receipt() {
        let pool = crate::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("in-memory pool creates");
        ensure_migration_table(&pool)
            .await
            .expect("migration receipt table creates");
        let migration = Migration {
            version: 900,
            name: "failed_direct_fixture".to_owned(),
            path: PathBuf::from("V900__failed_direct_fixture.sql"),
        };
        let result = apply_migration_sql(
            &pool,
            &migration,
            "PRAGMA foreign_keys = OFF;
             PRAGMA legacy_alter_table = ON;
             BEGIN IMMEDIATE;
             CREATE TABLE pr13_partial_ddl (id TEXT PRIMARY KEY);
             SELECT * FROM pr13_missing_table;
             INSERT INTO _migration (version, name, applied_at)
             VALUES (900, 'failed_direct_fixture', 'fixture');
             COMMIT;",
        )
        .await;
        assert!(
            result.is_err(),
            "fixture migration must fail mid-transaction"
        );

        let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .expect("foreign key PRAGMA reads after migration failure");
        let legacy_alter_table: i64 = sqlx::query_scalar("PRAGMA legacy_alter_table")
            .fetch_one(&pool)
            .await
            .expect("legacy alter PRAGMA reads after migration failure");
        assert_eq!(foreign_keys, 1);
        assert_eq!(legacy_alter_table, 0);
        let partial_table: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'pr13_partial_ddl'",
        )
        .fetch_one(&pool)
        .await
        .expect("partial DDL lookup succeeds");
        assert_eq!(partial_table, 0, "failed migration DDL rolls back");
        assert!(!is_applied(&pool, migration.version)
            .await
            .expect("receipt lookup succeeds"));
    }
}
