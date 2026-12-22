use super::*;
use crate::CreateWorkUnitReviewSubject;
use crate::FollowUpExecutionReceipt;
use sha2::{Digest, Sha256};
use sqlx::Column;
use std::collections::{BTreeSet, HashSet};

const STALLED_WORKER_RECOVERY: &str = include_str!("stalled_worker_recovery.sql");

impl SqliteDb {
    /// Resolve the exact WorkUnit, Agent and profile for the operator's fresh attempt.
    pub async fn stalled_worker_recovery(
        &self,
        task_id: &str,
        execution_id: &str,
        account_id: &str,
    ) -> Result<Option<(String, String, String)>> {
        Ok(sqlx::query_as(STALLED_WORKER_RECOVERY)
            .bind(task_id)
            .bind(execution_id)
            .bind(account_id)
            .fetch_optional(&self.pool)
            .await?)
    }
}

async fn task_role_has_capability_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: &str,
    role_name: &str,
    capability: &str,
) -> Result<bool> {
    let enabled: i64 = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM task_role role
            JOIN task_role_capability_configuration configuration
              ON configuration.task_role_id = role.id
            JOIN json_each(configuration.configuration_json, '$.capabilities') value
            WHERE role.task_id = ? AND role.role = ?
              AND json_extract(configuration.configuration_json, '$.schema_version') = 1
              AND value.type = 'text' AND value.value = ?
         )",
    )
    .bind(task_id)
    .bind(role_name)
    .bind(capability)
    .fetch_one(&mut **tx)
    .await?;
    Ok(enabled != 0)
}

fn validate_blocking_metadata_execution_identity(
    error_annotation: Option<&str>,
    blocked_json: Option<&str>,
    blocking_execution_id: &str,
) -> Result<()> {
    if let Some(raw) = error_annotation {
        let annotation: serde_json::Value = serde_json::from_str(raw).map_err(|error| {
            DbError::Check(format!("invalid Task blocking annotation JSON: {error}"))
        })?;
        if annotation
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_none()
            || annotation
                .get("blocked_execution_id")
                .and_then(serde_json::Value::as_str)
                != Some(blocking_execution_id)
        {
            return Err(DbError::VersionConflict);
        }
        if let Some(artifact) = annotation.get("artifact").filter(|value| !value.is_null()) {
            if artifact.get("kind").and_then(serde_json::Value::as_str) != Some("execution")
                || artifact.get("id").and_then(serde_json::Value::as_str)
                    != Some(blocking_execution_id)
            {
                return Err(DbError::VersionConflict);
            }
        }
    }
    if let Some(raw) = blocked_json {
        let metadata: serde_json::Value = serde_json::from_str(raw).map_err(|error| {
            DbError::Check(format!("invalid Task blocked metadata JSON: {error}"))
        })?;
        if metadata
            .get("execution_id")
            .and_then(serde_json::Value::as_str)
            != Some(blocking_execution_id)
        {
            return Err(DbError::VersionConflict);
        }
    }
    Ok(())
}

async fn validate_current_execution_block_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: &str,
    lifecycle_version: i64,
    lifecycle_reason_kind: Option<&str>,
    lifecycle_reason_ref: Option<&str>,
    blocking_execution_id: &str,
    blocking_work_unit_id: &str,
) -> Result<()> {
    if lifecycle_reason_kind.is_none() || lifecycle_reason_ref != Some(blocking_execution_id) {
        return Err(DbError::VersionConflict);
    }

    let transition = sqlx::query(
        "SELECT from_state, to_state, cause_kind, cause_ref, reason_kind, reason_ref
         FROM task_lifecycle_transition
         WHERE task_id = ? AND to_version = ?",
    )
    .bind(task_id)
    .bind(lifecycle_version)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(transition) = transition {
        if transition.try_get::<String, _>("from_state")? == "blocked"
            || transition.try_get::<String, _>("to_state")? != "blocked"
            || transition.try_get::<String, _>("cause_kind")? != "execution"
            || transition
                .try_get::<Option<String>, _>("cause_ref")?
                .as_deref()
                != Some(blocking_execution_id)
            || transition
                .try_get::<Option<String>, _>("reason_kind")?
                .as_deref()
                != lifecycle_reason_kind
            || transition
                .try_get::<Option<String>, _>("reason_ref")?
                .as_deref()
                != Some(blocking_execution_id)
        {
            return Err(DbError::VersionConflict);
        }
    }

    let exact_blocking_execution: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM execution e
             JOIN work_unit wu ON wu.id = e.work_unit_id
             WHERE e.id = ? AND e.task_id = ? AND e.work_unit_id = ?
               AND e.status IN ('completed', 'failed', 'cancelled')
               AND wu.task_id = ? AND wu.status = 'open'
         )",
    )
    .bind(blocking_execution_id)
    .bind(task_id)
    .bind(blocking_work_unit_id)
    .bind(task_id)
    .fetch_one(&mut **tx)
    .await?;
    if !exact_blocking_execution {
        return Err(DbError::VersionConflict);
    }
    Ok(())
}

fn actor_from_columns(kind: Option<String>, id: Option<String>) -> Result<Option<ActorRef>> {
    match (kind, id) {
        (None, None) => Ok(None),
        (Some(kind), Some(id)) => {
            let kind: ActorKind = parse_enum(kind)?;
            Ok(Some(match kind {
                ActorKind::Human => ActorRef::Human(id),
                ActorKind::Agent => ActorRef::Agent(id),
            }))
        }
        _ => Err(DbError::Check(
            "WorkUnit ActorRef columns are incomplete".to_owned(),
        )),
    }
}

fn actor_columns(actor: Option<&ActorRef>) -> (Option<String>, Option<String>) {
    actor
        .map(|actor| (Some(actor.kind().to_string()), Some(actor.id().to_owned())))
        .unwrap_or((None, None))
}

fn provenance_from_columns(
    kind: Option<String>,
    id: Option<String>,
    actor_kind: Option<String>,
) -> Result<Option<WorkUnitProvenance>> {
    match (kind, id, actor_kind) {
        (None, None, None) => Ok(None),
        (Some(kind), Some(id), actor_kind) => {
            let provenance = match kind.as_str() {
                "actor" => match actor_kind {
                    Some(actor_kind) => {
                        let actor_kind: ActorKind = parse_enum(actor_kind)?;
                        WorkUnitProvenance::Actor(match actor_kind {
                            ActorKind::Human => ActorRef::Human(id),
                            ActorKind::Agent => ActorRef::Agent(id),
                        })
                    }
                    None => WorkUnitProvenance::LegacyActor(id),
                },
                "work_unit" if actor_kind.is_none() => WorkUnitProvenance::WorkUnit(id),
                "artifact" if actor_kind.is_none() => WorkUnitProvenance::Artifact(id),
                "external" if actor_kind.is_none() => WorkUnitProvenance::External(id),
                _ => {
                    return Err(DbError::Check(
                        "WorkUnit provenance columns are inconsistent".to_owned(),
                    ));
                }
            };
            Ok(Some(provenance))
        }
        _ => Err(DbError::Check(
            "WorkUnit provenance columns are incomplete".to_owned(),
        )),
    }
}

fn provenance_columns(
    provenance: Option<&WorkUnitProvenance>,
) -> (Option<String>, Option<String>, Option<String>) {
    match provenance {
        None => (None, None, None),
        Some(WorkUnitProvenance::Actor(actor)) => (
            Some("actor".to_owned()),
            Some(actor.id().to_owned()),
            Some(actor.kind().to_string()),
        ),
        Some(WorkUnitProvenance::WorkUnit(id)) => {
            (Some("work_unit".to_owned()), Some(id.clone()), None)
        }
        Some(WorkUnitProvenance::Artifact(id)) => {
            (Some("artifact".to_owned()), Some(id.clone()), None)
        }
        Some(WorkUnitProvenance::External(id)) => {
            (Some("external".to_owned()), Some(id.clone()), None)
        }
        Some(WorkUnitProvenance::LegacyActor(id)) => {
            (Some("actor".to_owned()), Some(id.clone()), None)
        }
    }
}

fn map_work_unit(row: SqliteRow) -> Result<WorkUnit> {
    let execution_instructions = if row
        .columns()
        .iter()
        .any(|column| column.name() == "execution_instructions")
    {
        row.try_get("execution_instructions")?
    } else {
        None
    };
    Ok(WorkUnit {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        parent_work_unit_id: row.try_get("parent_work_unit_id")?,
        title: row.try_get("title")?,
        scope: row.try_get("scope")?,
        execution_instructions,
        status: parse_enum(row.try_get::<String, _>("status")?)?,
        role: row.try_get("role")?,
        assigned_actor: actor_from_columns(
            row.try_get("assigned_actor_kind")?,
            row.try_get("assigned_actor_id")?,
        )?,
        requires_integration: row.try_get::<i64, _>("requires_integration")? != 0,
        provenance: provenance_from_columns(
            row.try_get("provenance_kind")?,
            row.try_get("provenance_id")?,
            row.try_get("provenance_actor_kind")?,
        )?,
        review_approval_gate_id: row.try_get("review_approval_gate_id")?,
        review_approval_line_id: row.try_get("review_approval_line_id")?,
        created_by: actor_from_columns(
            Some(row.try_get("created_by_kind")?),
            Some(row.try_get("created_by_id")?),
        )?
        .ok_or_else(|| DbError::Check("WorkUnit creator ActorRef is missing".to_owned()))?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_dependency(row: SqliteRow) -> Result<WorkUnitDependency> {
    let created_by = actor_from_columns(
        Some(row.try_get("created_by_kind")?),
        Some(row.try_get("created_by_id")?),
    )?
    .ok_or_else(|| DbError::Check("WorkUnit dependency creator is missing".to_owned()))?;
    Ok(WorkUnitDependency {
        task_id: row.try_get("task_id")?,
        work_unit_id: row.try_get("work_unit_id")?,
        depends_on_work_unit_id: row.try_get("depends_on_work_unit_id")?,
        created_by,
        created_at: row.try_get("created_at")?,
        satisfied: row.try_get::<i64, _>("satisfied")? != 0,
    })
}

fn map_integration(row: SqliteRow) -> Result<WorkUnitIntegration> {
    Ok(WorkUnitIntegration {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        work_unit_id: row.try_get("work_unit_id")?,
        execution_id: row.try_get("execution_id")?,
        source_workspace_id: row.try_get("source_workspace_id")?,
        source_branch: row.try_get("source_branch")?,
        source_sha: row.try_get("source_sha")?,
        target_workspace_id: row.try_get("target_workspace_id")?,
        target_branch: row.try_get("target_branch")?,
        target_before_sha: row.try_get("target_before_sha")?,
        target_after_sha: row.try_get("target_after_sha")?,
        operation_idempotency_key: row.try_get("operation_idempotency_key")?,
        outcome: parse_enum(row.try_get::<String, _>("outcome")?)?,
        conflict_metadata_json: row.try_get("conflict_metadata_json")?,
        version: row.try_get("version")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_review_subject_repository(row: SqliteRow) -> Result<crate::WorkUnitReviewSubjectRepository> {
    Ok(crate::WorkUnitReviewSubjectRepository {
        review_work_unit_id: row.try_get("review_work_unit_id")?,
        task_id: row.try_get("task_id")?,
        repo_id: row.try_get("repo_id")?,
        reviewed_work_unit_id: row.try_get("reviewed_work_unit_id")?,
        reviewed_work_unit_version: row.try_get("reviewed_work_unit_version")?,
        result_execution_id: row.try_get("result_execution_id")?,
        result_artifact_id: row.try_get("result_artifact_id")?,
        result_commit_sha: row.try_get("result_commit_sha")?,
        result_workspace_id: row.try_get("result_workspace_id")?,
        workspace_snapshot_digest: row.try_get("workspace_snapshot_digest")?,
        created_at: row.try_get("created_at")?,
    })
}

fn map_result_requirement_repository(
    row: SqliteRow,
) -> Result<crate::WorkUnitResultRequirementRepository> {
    Ok(crate::WorkUnitResultRequirementRepository {
        work_unit_id: row.try_get("work_unit_id")?,
        task_id: row.try_get("task_id")?,
        repo_id: row.try_get("repo_id")?,
        source_work_unit_id: row.try_get("source_work_unit_id")?,
        source_work_unit_version: row.try_get("source_work_unit_version")?,
        result_execution_id: row.try_get("result_execution_id")?,
        result_artifact_id: row.try_get("result_artifact_id")?,
        result_commit_sha: row.try_get("result_commit_sha")?,
        result_workspace_id: row.try_get("result_workspace_id")?,
        workspace_snapshot_digest: row.try_get("workspace_snapshot_digest")?,
        created_at: row.try_get("created_at")?,
    })
}

async fn append_event(
    db: &SqliteDb,
    tx: &mut Transaction<'_, Sqlite>,
    event: &CreateDomainEvent,
) -> Result<DomainEvent> {
    DomainEventRepo::append_event_in_tx(db, tx, event).await
}

struct WorkUnitExecutionWorkspace {
    workspace_id: String,
    repo_id: String,
    base_ref: String,
}

async fn validate_work_unit_execution_leases_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    admission: &CreateWorkUnitExecution,
    requires_integration: bool,
) -> Result<()> {
    let reviewer = admission.execution.role.eq_ignore_ascii_case("reviewer")
        || task_role_has_capability_in_tx(
            tx,
            &admission.execution.task_id,
            &admission.execution.role,
            "formal_review",
        )
        .await?;
    let expected_workspaces = if requires_integration && !reviewer {
        sqlx::query(
            "SELECT workspace.id AS workspace_id, workspace.repo_id,
                    COALESCE(workspace.before_sha, repo.default_branch) AS base_ref
             FROM workspace_scope scope
             JOIN workspace_group group_row
               ON group_row.id = scope.workspace_group_id
              AND group_row.task_id = scope.task_id
              AND group_row.work_unit_id = scope.work_unit_id
             JOIN workspace workspace
               ON workspace.id = scope.workspace_id AND workspace.task_id = scope.task_id
             JOIN work_unit_repository_set_revision pin
               ON pin.work_unit_id = scope.work_unit_id AND pin.task_id = scope.task_id
             JOIN task_repository_set_revision_repo repository
               ON repository.task_id = pin.task_id AND repository.revision = pin.revision
              AND repository.repo_id = workspace.repo_id
              AND repository.role IN ('primary', 'affected')
             JOIN repo repo ON repo.id = workspace.repo_id
             WHERE scope.work_unit_id = ? AND scope.task_id = ?
               AND scope.scope_kind = 'work_unit'
               AND workspace.status = 'ready'
               AND (NOT EXISTS (
                   SELECT 1 FROM work_unit_repository selected
                   WHERE selected.work_unit_id = scope.work_unit_id
               ) OR EXISTS (
                   SELECT 1 FROM work_unit_repository selected
                   WHERE selected.work_unit_id = scope.work_unit_id
                     AND selected.repo_id = workspace.repo_id
               ))
             ORDER BY repository.position, workspace.repo_id",
        )
        .bind(&admission.work_unit_id)
        .bind(&admission.execution.task_id)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|row| {
            Ok(WorkUnitExecutionWorkspace {
                workspace_id: row.try_get("workspace_id")?,
                repo_id: row.try_get("repo_id")?,
                base_ref: row.try_get("base_ref")?,
            })
        })
        .collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };

    if requires_integration && !reviewer && expected_workspaces.is_empty() {
        return Err(DbError::WorkUnitWorkspaceUnavailable);
    }

    let primary_workspace_id: Option<String> = sqlx::query_scalar(
        "SELECT scope.workspace_id
         FROM workspace_scope scope
         JOIN workspace workspace
           ON workspace.id = scope.workspace_id AND workspace.task_id = scope.task_id
         JOIN work_unit_repository_set_revision pin
           ON pin.work_unit_id = scope.work_unit_id AND pin.task_id = scope.task_id
         JOIN task_repository_set_revision_repo repository
           ON repository.task_id = pin.task_id AND repository.revision = pin.revision
          AND repository.role = 'primary'
         WHERE scope.work_unit_id = ? AND scope.task_id = ?
           AND scope.scope_kind = 'work_unit' AND workspace.repo_id = repository.repo_id",
    )
    .bind(&admission.work_unit_id)
    .bind(&admission.execution.task_id)
    .fetch_optional(&mut **tx)
    .await?;
    let expected_execution_workspace = if requires_integration && !reviewer {
        primary_workspace_id
    } else {
        None
    };
    if admission.execution.workspace_id != expected_execution_workspace {
        return Err(DbError::Check(
            "WorkUnit Execution Workspace must mirror its selected primary repository".to_owned(),
        ));
    }

    if expected_workspaces.len() != admission.workspace_leases.len() {
        return Err(DbError::Check(
            "WorkUnit repository Execution requires one exact WorkspaceLease per writable Workspace"
                .to_owned(),
        ));
    }
    let actor = admission.execution.actor_ref.as_ref();
    let mut lease_workspace_ids = HashSet::with_capacity(admission.workspace_leases.len());
    for lease in &admission.workspace_leases {
        let expected = expected_workspaces
            .iter()
            .find(|workspace| {
                workspace.workspace_id == lease.workspace_id.as_deref().unwrap_or_default()
            })
            .ok_or_else(|| {
                DbError::Check(
                    "WorkUnit WorkspaceLease does not bind a writable Workspace in its group"
                        .to_owned(),
                )
            })?;
        if lease.task_id != admission.execution.task_id
            || lease.work_unit_id.as_deref() != Some(admission.work_unit_id.as_str())
            || lease.workspace_id.as_deref() != Some(expected.workspace_id.as_str())
            || lease.repository_binding_id != expected.repo_id
            || lease.base_ref != expected.base_ref
            || lease.execution_id != admission.execution.id
            || lease.role != "worker"
            || Some(lease.assigned_principal_type.as_str())
                != actor.map(|actor| actor.kind().to_string()).as_deref()
            || actor.map(|actor| actor.id()) != Some(lease.assigned_principal_id.as_str())
            || !lease_workspace_ids.insert(expected.workspace_id.as_str())
        {
            return Err(DbError::Check(
                "WorkUnit WorkspaceLease does not match its Execution and repository binding"
                    .to_owned(),
            ));
        }
    }
    Ok(())
}

/// A scheduled range review has no plan Artifact provenance. Bind it before
/// the admission, leases, checkpoint transition or pending Start can commit.
async fn bind_batch_range_review(
    tx: &mut Transaction<'_, Sqlite>,
    execution: &Execution,
) -> Result<()> {
    let required: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM work_unit_review_range r
            JOIN task_coordination c ON c.task_id = r.task_id
            JOIN project_plan_batch_coordination_authorization a
              ON a.task_id = c.task_id AND a.authorization_version = c.authorization_version
            WHERE r.review_work_unit_id = ? AND r.task_id = ?
         )",
    )
    .bind(execution.work_unit_id.as_deref())
    .bind(&execution.task_id)
    .fetch_one(&mut **tx)
    .await?;
    if required {
        let link = sqlx::query(include_str!("batch_range_review.sql"))
            .bind(&execution.id)
            .execute(&mut **tx)
            .await?;
        if link.rows_affected() != 1 {
            return Err(DbError::ProjectPlanBatchInactive);
        }
    }
    Ok(())
}

async fn insert_work_unit_execution_in_tx(
    db: &SqliteDb,
    tx: &mut Transaction<'_, Sqlite>,
    admission: CreateWorkUnitExecution,
    artifact_input_ids: Vec<String>,
    event_input: &CreateDomainEvent,
) -> Result<(Execution, DomainEvent)> {
    let requires_integration = sqlx::query_scalar::<_, i64>(
        "SELECT requires_integration FROM work_unit WHERE id = ? AND task_id = ?",
    )
    .bind(&admission.work_unit_id)
    .bind(&admission.execution.task_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(DbError::NotFound)?
        != 0;
    if admission.execution.status != ExecutionStatus::Running {
        return Err(DbError::Check(
            "WorkUnit Executions require a running Execution".to_owned(),
        ));
    }
    validate_work_unit_execution_leases_in_tx(tx, &admission, requires_integration).await?;

    let execution = SqliteDb::create_execution_in_tx(
        tx,
        &admission.execution,
        Some((&admission.work_unit_id, admission.work_unit_version)),
    )
    .await
    .map_err(|error| match error {
        DbError::Sqlx(error) => work_unit_write_error(error),
        error => error,
    })?;
    if execution.agent_id.is_some() {
        bind_batch_range_review(tx, &execution).await?;
    }
    for artifact_id in artifact_input_ids {
        super::collaboration::pin_execution_artifact_input_in_tx(
            tx,
            &admission.execution.id,
            &artifact_id,
            &admission.execution.created_at,
        )
        .await?;
    }
    for lease in admission.workspace_leases {
        super::workspace_lease::insert_workspace_lease_in_tx(tx, lease).await?;
    }
    let event = append_event(db, tx, event_input).await?;
    if let Some(crate::ActorRef::Agent(agent_id)) = admission.execution.actor_ref.as_ref() {
        if admission.execution.agent_id.as_deref() == Some(agent_id.as_str()) {
            let pending = CreateDomainEvent {
                id: crate::new_uuid_v4(),
                event_type: "execution.provider_start_pending".to_owned(),
                entity_type: "execution".to_owned(),
                entity_id: execution.id.clone(),
                actor_type: "agent".to_owned(),
                actor_id: Some(agent_id.clone()),
                scope_type: "task".to_owned(),
                scope_id: execution.task_id.clone(),
                correlation_id: execution.id.clone(),
                causation_id: execution.parent_execution_id.clone(),
                causation_depth: i64::from(execution.parent_execution_id.is_some()),
                dedupe_key: Some(format!("execution.provider_start_pending:{}", execution.id)),
                payload_json: serde_json::json!({
                    "execution_id": execution.id,
                    "task_id": execution.task_id,
                    "work_unit_id": execution.work_unit_id,
                    "agent_id": agent_id,
                    "status": "running",
                })
                .to_string(),
                created_at: execution.created_at.clone(),
            };
            append_event(db, tx, &pending).await?;
        }
    }
    Ok((execution, event))
}

fn work_unit_write_error(error: sqlx::Error) -> DbError {
    if let Some(error) = super::work_unit_execution_admission_error(&error) {
        return error;
    }
    if let Some(error) = super::project_plan_batch_write_error(&error) {
        return error;
    }
    if let sqlx::Error::Database(database_error) = &error {
        let message = database_error.message().to_ascii_lowercase();
        if message.contains("dependency would create a cycle")
            || message.contains("dependency would create a combined review cycle")
        {
            return DbError::CycleDetected;
        }
        if message.contains("unique constraint failed: work_unit_dependency") {
            return DbError::IdempotencyConflict;
        }
        if message.contains("unique constraint failed") && message.contains("work_unit_integration")
        {
            return DbError::TaskIntegrationOperationBusy;
        }
        if message.contains("version") || message.contains("immutable") {
            return DbError::VersionConflict;
        }
        if message.contains("workunit repository scope must be writable") {
            return DbError::Check(database_error.message().to_owned());
        }
        if message.contains("constraint failed")
            || message.contains("invalid")
            || message == "review subject must name an exact same-task result and independent formal reviewer"
        {
            return DbError::Check(database_error.message().to_owned());
        }
    }
    check_error(error)
}

/// Inserts a new open WorkUnit pinned to the Task's current repository set,
/// with its repository scope and Artifact inputs, inside the caller's
/// transaction. The caller appends the domain events.
pub(super) async fn insert_work_unit_with_current_pin_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    input: &CreateWorkUnit,
) -> Result<()> {
    let (assigned_kind, assigned_id) = actor_columns(input.assigned_actor.as_ref());
    let (provenance_kind, provenance_id, provenance_actor_kind) =
        provenance_columns(input.provenance.as_ref());
    let created_kind = input.created_by.kind().to_string();
    let created_id = input.created_by.id().to_owned();
    let now = input.created_at.as_str();
    let revision =
        super::task_repository::ensure_initial_current_revision_in_tx(transaction, &input.task_id)
            .await?;
    let tx: &mut sqlx::SqliteConnection = transaction;
    sqlx::query(
        "INSERT INTO work_unit (
                id, task_id, parent_work_unit_id, title, scope, status, role,
                assigned_actor_kind, assigned_actor_id, requires_integration,
                provenance_kind, provenance_id, provenance_actor_kind,
                review_approval_gate_id, review_approval_line_id,
                created_by_kind, created_by_id,
                version, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, 'open', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(&input.id)
    .bind(&input.task_id)
    .bind(input.parent_work_unit_id.as_deref())
    .bind(&input.title)
    .bind(&input.scope)
    .bind(&input.role)
    .bind(assigned_kind.as_deref())
    .bind(assigned_id.as_deref())
    .bind(i64::from(input.requires_integration))
    .bind(provenance_kind.as_deref())
    .bind(provenance_id.as_deref())
    .bind(provenance_actor_kind.as_deref())
    .bind(input.review_approval_gate_id.as_deref())
    .bind(input.review_approval_line_id.as_deref())
    .bind(&created_kind)
    .bind(&created_id)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(work_unit_write_error)?;
    sqlx::query(
        "INSERT INTO work_unit_repository_set_revision (work_unit_id, task_id, revision)
         VALUES (?, ?, ?)",
    )
    .bind(&input.id)
    .bind(&input.task_id)
    .bind(revision.revision)
    .execute(&mut *tx)
    .await
    .map_err(work_unit_write_error)?;
    for repo_id in &input.repository_ids {
        sqlx::query(
            "INSERT INTO work_unit_repository (work_unit_id, task_id, repo_id, created_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(&input.id)
        .bind(&input.task_id)
        .bind(repo_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
    }
    for artifact_id in &input.artifact_input_ids {
        let artifact = sqlx::query(
            "SELECT artifact.digest, producer.execution_id
             FROM artifact artifact
             JOIN artifact_execution_producer producer
               ON producer.artifact_id = artifact.id AND producer.task_id = artifact.task_id
             JOIN execution execution
               ON execution.id = producer.execution_id AND execution.task_id = producer.task_id
             WHERE artifact.id = ? AND artifact.task_id = ? AND execution.status = 'completed'",
        )
        .bind(artifact_id)
        .bind(&input.task_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Check(
                "WorkUnit Artifact input must be a completed same-Task producer result".to_owned(),
            )
        })?;
        let digest: Option<String> = artifact.try_get("digest")?;
        let digest = digest
            .filter(|digest| !digest.trim().is_empty())
            .ok_or_else(|| {
                DbError::Check("WorkUnit Artifact inputs require a persisted digest".to_owned())
            })?;
        let producer_execution_id: String = artifact.try_get("execution_id")?;
        sqlx::query(
            "INSERT INTO work_unit_artifact_input (
                work_unit_id, task_id, artifact_id, artifact_digest,
                producer_execution_id, created_at
             ) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&input.id)
        .bind(&input.task_id)
        .bind(artifact_id)
        .bind(digest)
        .bind(producer_execution_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
    }
    if let Some(execution_instructions) = input.execution_instructions.as_deref() {
        sqlx::query("UPDATE work_unit SET execution_instructions = ? WHERE id = ? AND task_id = ?")
            .bind(execution_instructions)
            .bind(&input.id)
            .bind(&input.task_id)
            .execute(&mut *tx)
            .await
            .map_err(work_unit_write_error)?;
    }
    Ok(())
}

/// Adds one dependency to an open WorkUnit and advances its version inside the
/// caller's transaction. The caller appends the domain events.
pub(super) async fn add_dependency_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    input: &AddWorkUnitDependency,
) -> Result<()> {
    let unit = sqlx::query("SELECT task_id, version, status FROM work_unit WHERE id = ?")
        .bind(&input.work_unit_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(DbError::NotFound)?;
    let task_id: String = unit.try_get("task_id")?;
    let version: i64 = unit.try_get("version")?;
    let status: String = unit.try_get("status")?;
    if version != input.expected_version {
        return Err(DbError::VersionConflict);
    }
    if status != "open" {
        return Err(DbError::InvalidTransition);
    }
    let (creator_kind, creator_id) = actor_columns(Some(&input.created_by));
    let result = sqlx::query(
        "INSERT INTO work_unit_dependency (
             task_id, work_unit_id, depends_on_work_unit_id,
             created_by_kind, created_by_id, created_at
         ) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&task_id)
    .bind(&input.work_unit_id)
    .bind(&input.depends_on_work_unit_id)
    .bind(creator_kind.as_deref())
    .bind(creator_id.as_deref())
    .bind(&input.created_at)
    .execute(&mut **tx)
    .await
    .map_err(work_unit_write_error)?;
    if result.rows_affected() == 0 {
        return Err(DbError::IdempotencyConflict);
    }
    let changed = sqlx::query(
        "UPDATE work_unit SET version = version + 1, updated_at = ?
         WHERE id = ? AND version = ? AND status = 'open'",
    )
    .bind(&input.created_at)
    .bind(&input.work_unit_id)
    .bind(input.expected_version)
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(DbError::VersionConflict);
    }
    Ok(())
}

async fn create_work_unit_row(
    db: &SqliteDb,
    input: CreateWorkUnit,
    subject: Option<CreateWorkUnitReviewSubject>,
    subject_repositories: Option<&[crate::WorkUnitReviewSubjectRepository]>,
    event_input: CreateDomainEvent,
) -> Result<CollaborationWrite<WorkUnit>> {
    let now = input.created_at.clone();
    let mut tx = db.pool.begin_with("BEGIN IMMEDIATE").await?;
    insert_work_unit_with_current_pin_in_tx(&mut tx, &input).await?;
    if let Some(subject) = subject {
        if subject.review_work_unit_id != input.id || subject.task_id != input.task_id {
            return Err(DbError::Check(
                "review subject identity must match the new WorkUnit and Task".to_owned(),
            ));
        }
        if let (
            Some(manifest_json),
            Some(manifest_digest),
            Some(result_execution_id),
            Some(result_artifact_id),
        ) = (
            subject.manifest_json.as_deref(),
            subject.manifest_digest.as_deref(),
            subject.result_execution_id.as_deref(),
            subject.result_artifact_id.as_deref(),
        ) {
            let existing_manifest = sqlx::query(
                "SELECT task_id, work_unit_id, work_unit_version,
                        delivery_artifact_digest, manifest_json, manifest_digest
                 FROM work_unit_artifact_manifest
                 WHERE execution_id = ? AND delivery_artifact_id = ?",
            )
            .bind(result_execution_id)
            .bind(result_artifact_id)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(existing) = existing_manifest {
                let matches_same_delivery = existing.try_get::<String, _>("task_id")?
                    == subject.task_id
                    && existing.try_get::<String, _>("work_unit_id")?
                        == subject.reviewed_work_unit_id
                    && existing.try_get::<Option<i64>, _>("work_unit_version")?
                        == subject.reviewed_work_unit_version
                    && existing.try_get::<String, _>("manifest_json")? == manifest_json
                    && existing.try_get::<String, _>("manifest_digest")? == manifest_digest;
                if !matches_same_delivery {
                    return Err(DbError::Check(
                        "an existing Artifact manifest for this result has different exact content"
                            .to_owned(),
                    ));
                }
            } else {
                let manifest_id = crate::new_uuid_v4();
                sqlx::query(
                    "INSERT INTO work_unit_artifact_manifest (
                        id, task_id, work_unit_id, work_unit_version, execution_id,
                        delivery_artifact_id, delivery_artifact_digest, manifest_json,
                        manifest_digest, created_at
                     )
                     SELECT ?, ?, ?, ?, ?, ?, artifact.digest, ?, ?, ?
                     FROM artifact
                     WHERE artifact.id = ? AND artifact.task_id = ?",
                )
                .bind(&manifest_id)
                .bind(&subject.task_id)
                .bind(&subject.reviewed_work_unit_id)
                .bind(subject.reviewed_work_unit_version)
                .bind(result_execution_id)
                .bind(result_artifact_id)
                .bind(manifest_json)
                .bind(manifest_digest)
                .bind(&subject.created_at)
                .bind(result_artifact_id)
                .bind(&subject.task_id)
                .execute(&mut *tx)
                .await
                .map_err(work_unit_write_error)?;
            }
        }
        sqlx::query(
            "INSERT INTO work_unit_review_subject (
                    review_work_unit_id, task_id, reviewed_work_unit_id,
                    reviewed_work_unit_version, result_execution_id, result_artifact_id,
                    result_commit_sha, result_workspace_id, workspace_snapshot_digest, created_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&subject.review_work_unit_id)
        .bind(&subject.task_id)
        .bind(&subject.reviewed_work_unit_id)
        .bind(subject.reviewed_work_unit_version)
        .bind(&subject.result_execution_id)
        .bind(&subject.result_artifact_id)
        .bind(&subject.result_commit_sha)
        .bind(&subject.result_workspace_id)
        .bind(&subject.workspace_snapshot_digest)
        .bind(&subject.created_at)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
        if let Some(repositories) = subject_repositories {
            for repository in repositories {
                if repository.review_work_unit_id != subject.review_work_unit_id
                    || repository.task_id != subject.task_id
                    || repository.reviewed_work_unit_id != subject.reviewed_work_unit_id
                {
                    return Err(DbError::Check(
                        "review subject repository identity must match its scalar subject"
                            .to_owned(),
                    ));
                }
                sqlx::query(
                    "INSERT INTO work_unit_review_subject_repository (
                        review_work_unit_id, task_id, repo_id, reviewed_work_unit_id,
                        reviewed_work_unit_version, result_execution_id, result_artifact_id,
                        result_commit_sha, result_workspace_id, workspace_snapshot_digest,
                        created_at
                     ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&repository.review_work_unit_id)
                .bind(&repository.task_id)
                .bind(&repository.repo_id)
                .bind(&repository.reviewed_work_unit_id)
                .bind(repository.reviewed_work_unit_version)
                .bind(repository.result_execution_id.as_deref())
                .bind(repository.result_artifact_id.as_deref())
                .bind(repository.result_commit_sha.as_deref())
                .bind(repository.result_workspace_id.as_deref())
                .bind(repository.workspace_snapshot_digest.as_deref())
                .bind(&repository.created_at)
                .execute(&mut *tx)
                .await
                .map_err(work_unit_write_error)?;
            }
        }
    } else if subject_repositories.is_some_and(|repositories| !repositories.is_empty()) {
        return Err(DbError::Check(
            "review subject repositories require their scalar subject".to_owned(),
        ));
    }
    let event = append_event(db, &mut tx, &event_input).await?;
    let record = WorkUnit {
        id: input.id,
        task_id: input.task_id,
        parent_work_unit_id: input.parent_work_unit_id,
        title: input.title,
        scope: input.scope,
        execution_instructions: input.execution_instructions,
        status: WorkUnitStatus::Open,
        role: input.role,
        assigned_actor: input.assigned_actor,
        requires_integration: input.requires_integration,
        provenance: input.provenance,
        review_approval_gate_id: input.review_approval_gate_id,
        review_approval_line_id: input.review_approval_line_id,
        created_by: input.created_by,
        version: 1,
        created_at: now.clone(),
        updated_at: now,
    };
    tx.commit().await?;
    Ok(CollaborationWrite { record, event })
}

#[async_trait]
impl WorkUnitRepo for SqliteDb {
    async fn create(
        &self,
        input: CreateWorkUnit,
        event: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnit>> {
        create_work_unit_row(self, input, None, None, event).await
    }

    async fn create_with_review_subject(
        &self,
        input: CreateWorkUnit,
        subject: CreateWorkUnitReviewSubject,
        event: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnit>> {
        create_work_unit_row(self, input, Some(subject), None, event).await
    }

    async fn create_with_review_subject_repositories(
        &self,
        input: CreateWorkUnit,
        subject: CreateWorkUnitReviewSubject,
        repositories: &[crate::WorkUnitReviewSubjectRepository],
        event: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnit>> {
        create_work_unit_row(self, input, Some(subject), Some(repositories), event).await
    }

    async fn get_task_id(&self, id: &str) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar("SELECT task_id FROM work_unit WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    async fn get_by_id(&self, id: &str) -> Result<Option<WorkUnit>> {
        sqlx::query("SELECT * FROM work_unit WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .map(map_work_unit)
            .transpose()
    }

    async fn list_by_task(&self, task_id: &str) -> Result<Vec<WorkUnit>> {
        sqlx::query("SELECT * FROM work_unit WHERE task_id = ? ORDER BY created_at, id")
            .bind(task_id)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(map_work_unit)
            .collect()
    }

    async fn list_repository_ids(&self, work_unit_id: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            &format!("SELECT scope.repo_id {SCOPE_FROM} WHERE scope.work_unit_id = ? ORDER BY repository.position, scope.repo_id"),
        )
        .bind(work_unit_id)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn list_review_subject_repositories(
        &self,
        work_unit_id: &str,
    ) -> Result<Vec<crate::WorkUnitReviewSubjectRepository>> {
        sqlx::query(
            "SELECT subject.*
             FROM work_unit_review_subject_repository subject
             JOIN work_unit_repository_set_revision pin
               ON pin.work_unit_id = subject.reviewed_work_unit_id
              AND pin.task_id = subject.task_id
             LEFT JOIN task_repository_set_revision_repo repository
               ON repository.task_id = pin.task_id AND repository.revision = pin.revision
              AND repository.repo_id = subject.repo_id
             WHERE subject.review_work_unit_id = ?
             ORDER BY repository.position, subject.repo_id",
        )
        .bind(work_unit_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(map_review_subject_repository)
        .collect()
    }

    async fn freeze_review_subject_repositories(
        &self,
        review_work_unit_id: &str,
        rows: &[crate::WorkUnitReviewSubjectRepository],
    ) -> Result<Vec<crate::WorkUnitReviewSubjectRepository>> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let existing_rows = sqlx::query(
            "SELECT * FROM work_unit_review_subject_repository
             WHERE review_work_unit_id = ? ORDER BY repo_id",
        )
        .bind(review_work_unit_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(map_review_subject_repository)
        .collect::<Result<Vec<_>>>()?;
        if existing_rows.len() != rows.len() {
            return Err(DbError::VersionConflict);
        }

        for row in rows {
            if row.review_work_unit_id != review_work_unit_id {
                return Err(DbError::Check(
                    "review subject repositories must bind the exact reviewer WorkUnit".to_owned(),
                ));
            }
            let current = existing_rows
                .iter()
                .find(|existing| existing.repo_id == row.repo_id)
                .ok_or(DbError::VersionConflict)?;
            let identity_matches = current.task_id == row.task_id
                && current.reviewed_work_unit_id == row.reviewed_work_unit_id
                && current.created_at == row.created_at;
            if !identity_matches {
                return Err(DbError::VersionConflict);
            }
            if row.reviewed_work_unit_version.is_none() || row.result_execution_id.is_none() {
                return Err(DbError::Check(
                    "frozen review subject repository requires its exact version and Execution"
                        .to_owned(),
                ));
            }
            if current == row {
                continue;
            }
            if current.reviewed_work_unit_version.is_some()
                || current.result_execution_id.is_some()
                || row.reviewed_work_unit_version.is_none()
                || row.result_execution_id.is_none()
            {
                return Err(DbError::VersionConflict);
            }
            let updated = sqlx::query(
                "UPDATE work_unit_review_subject_repository
                 SET reviewed_work_unit_version = ?, result_execution_id = ?,
                     result_artifact_id = ?, result_commit_sha = ?,
                     result_workspace_id = ?, workspace_snapshot_digest = ?
                 WHERE review_work_unit_id = ? AND repo_id = ?",
            )
            .bind(row.reviewed_work_unit_version)
            .bind(row.result_execution_id.as_deref())
            .bind(row.result_artifact_id.as_deref())
            .bind(row.result_commit_sha.as_deref())
            .bind(row.result_workspace_id.as_deref())
            .bind(row.workspace_snapshot_digest.as_deref())
            .bind(review_work_unit_id)
            .bind(&row.repo_id)
            .execute(&mut *tx)
            .await
            .map_err(work_unit_write_error)?;
            if updated.rows_affected() != 1 {
                return Err(DbError::VersionConflict);
            }
        }

        let frozen = sqlx::query(
            "SELECT * FROM work_unit_review_subject_repository
             WHERE review_work_unit_id = ? ORDER BY repo_id",
        )
        .bind(review_work_unit_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(map_review_subject_repository)
        .collect::<Result<Vec<_>>>()?;
        if frozen.len() != rows.len() || frozen.iter().any(|row| !rows.contains(row)) {
            return Err(DbError::VersionConflict);
        }
        tx.commit().await?;
        Ok(frozen)
    }

    async fn list_result_requirement_repositories(
        &self,
        work_unit_id: &str,
    ) -> Result<Vec<crate::WorkUnitResultRequirementRepository>> {
        sqlx::query(
            "SELECT requirement.*
             FROM work_unit_result_requirement_repository requirement
             JOIN work_unit_repository_set_revision pin
               ON pin.work_unit_id = requirement.source_work_unit_id
              AND pin.task_id = requirement.task_id
             LEFT JOIN task_repository_set_revision_repo repository
               ON repository.task_id = pin.task_id AND repository.revision = pin.revision
              AND repository.repo_id = requirement.repo_id
             WHERE requirement.work_unit_id = ?
             ORDER BY repository.position, requirement.repo_id",
        )
        .bind(work_unit_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(map_result_requirement_repository)
        .collect()
    }

    async fn insert_result_requirement_repositories_in_tx(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        rows: &[crate::WorkUnitResultRequirementRepository],
    ) -> Result<()> {
        let mut keys = HashSet::with_capacity(rows.len());
        for row in rows {
            if !keys.insert((row.work_unit_id.as_str(), row.repo_id.as_str())) {
                return Err(DbError::Check(
                    "result requirement repositories contain a duplicate WorkUnit/repository"
                        .to_owned(),
                ));
            }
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
            .execute(&mut **tx)
            .await
            .map_err(work_unit_write_error)?;
        }
        Ok(())
    }

    async fn update(
        &self,
        input: UpdateWorkUnit,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnit>> {
        let mut tx = self.pool.begin().await?;
        let current = sqlx::query("SELECT * FROM work_unit WHERE id = ?")
            .bind(&input.id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(DbError::NotFound)?;
        let current = map_work_unit(current)?;
        if current.version != input.expected_version {
            return Err(DbError::VersionConflict);
        }
        if current.status != WorkUnitStatus::Open {
            return Err(DbError::InvalidTransition);
        }
        let title = input.title.as_deref().unwrap_or(&current.title);
        let scope = input.scope.as_deref().unwrap_or(&current.scope);
        let execution_instructions = input
            .execution_instructions
            .as_ref()
            .unwrap_or(&current.execution_instructions);
        let parent_id = input
            .parent_work_unit_id
            .as_ref()
            .unwrap_or(&current.parent_work_unit_id);
        let requires_integration = input
            .requires_integration
            .unwrap_or(current.requires_integration);
        let result = sqlx::query(
            "UPDATE work_unit SET title = ?, scope = ?, execution_instructions = ?,
                 parent_work_unit_id = ?, requires_integration = ?,
                 version = version + 1, updated_at = ?
             WHERE id = ? AND version = ? AND status = 'open'",
        )
        .bind(title)
        .bind(scope)
        .bind(execution_instructions.as_deref())
        .bind(parent_id.as_deref())
        .bind(i64::from(requires_integration))
        .bind(&input.updated_at)
        .bind(&input.id)
        .bind(input.expected_version)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
        if result.rows_affected() == 0 {
            return Err(DbError::VersionConflict);
        }
        let event = append_event(self, &mut tx, &event_input).await?;
        let record = map_work_unit(
            sqlx::query("SELECT * FROM work_unit WHERE id = ?")
                .bind(&input.id)
                .fetch_one(&mut *tx)
                .await?,
        )?;
        tx.commit().await?;
        Ok(CollaborationWrite { record, event })
    }

    async fn allocate(
        &self,
        input: AllocateWorkUnit,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnit>> {
        let (assigned_kind, assigned_id) = actor_columns(input.assigned_actor.as_ref());
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "UPDATE work_unit SET role = ?, assigned_actor_kind = ?, assigned_actor_id = ?,
                 version = version + 1, updated_at = ?
             WHERE id = ? AND version = ? AND status = 'open'",
        )
        .bind(&input.role)
        .bind(assigned_kind.as_deref())
        .bind(assigned_id.as_deref())
        .bind(&input.updated_at)
        .bind(&input.id)
        .bind(input.expected_version)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
        if result.rows_affected() == 0 {
            return Err(DbError::VersionConflict);
        }
        let event = append_event(self, &mut tx, &event_input).await?;
        let record = map_work_unit(
            sqlx::query("SELECT * FROM work_unit WHERE id = ?")
                .bind(&input.id)
                .fetch_one(&mut *tx)
                .await?,
        )?;
        tx.commit().await?;
        Ok(CollaborationWrite { record, event })
    }

    async fn transition(
        &self,
        input: TransitionWorkUnit,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnit>> {
        transition_work_unit_inner(self, input, None, event_input).await
    }

    async fn transition_with_coordination_fence(
        &self,
        input: TransitionWorkUnit,
        expected_authorization_version: i64,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnit>> {
        transition_work_unit_inner(
            self,
            input,
            Some(expected_authorization_version),
            event_input,
        )
        .await
    }

    async fn list_dependencies(&self, id: &str) -> Result<Vec<WorkUnitDependency>> {
        let rows = sqlx::query(&format!(
            "{DEPENDENCY_SELECT} WHERE d.work_unit_id = ? ORDER BY d.depends_on_work_unit_id"
        ))
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(map_dependency).collect()
    }

    async fn list_active_execution_ids(&self, id: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM execution WHERE work_unit_id = ? AND status = 'running' ORDER BY created_at, id",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn add_dependency(
        &self,
        input: AddWorkUnitDependency,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnitDependency>> {
        let mut tx = self.pool.begin().await?;
        add_dependency_in_tx(&mut tx, &input).await?;
        let event = append_event(self, &mut tx, &event_input).await?;
        let record = map_dependency(
            sqlx::query(
                "SELECT d.*, CASE WHEN p.status = 'completed'
                       AND (p.requires_integration = 0 OR EXISTS (
                           SELECT 1 FROM work_unit_integration i
                           WHERE i.work_unit_id = p.id AND i.task_id = p.task_id
                             AND i.outcome = 'success'
                       )) THEN 1 ELSE 0 END AS satisfied
                 FROM work_unit_dependency d
                 JOIN work_unit p ON p.id = d.depends_on_work_unit_id AND p.task_id = d.task_id
                 WHERE d.work_unit_id = ? AND d.depends_on_work_unit_id = ?",
            )
            .bind(&input.work_unit_id)
            .bind(&input.depends_on_work_unit_id)
            .fetch_one(&mut *tx)
            .await?,
        )?;
        tx.commit().await?;
        Ok(CollaborationWrite { record, event })
    }

    async fn remove_dependency(
        &self,
        input: RemoveWorkUnitDependency,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnit>> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "DELETE FROM work_unit_dependency
             WHERE work_unit_id = ? AND depends_on_work_unit_id = ?
               AND task_id = (SELECT task_id FROM work_unit WHERE id = ?)",
        )
        .bind(&input.work_unit_id)
        .bind(&input.depends_on_work_unit_id)
        .bind(&input.work_unit_id)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        let changed = sqlx::query(
            "UPDATE work_unit SET version = version + 1, updated_at = ?
             WHERE id = ? AND version = ? AND status = 'open'",
        )
        .bind(&input.updated_at)
        .bind(&input.work_unit_id)
        .bind(input.expected_version)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 0 {
            return Err(DbError::VersionConflict);
        }
        let event = append_event(self, &mut tx, &event_input).await?;
        let record = map_work_unit(
            sqlx::query("SELECT * FROM work_unit WHERE id = ?")
                .bind(&input.work_unit_id)
                .fetch_one(&mut *tx)
                .await?,
        )?;
        tx.commit().await?;
        Ok(CollaborationWrite { record, event })
    }

    async fn list_integrations(&self, id: &str) -> Result<Vec<WorkUnitIntegration>> {
        let rows = sqlx::query(
            "SELECT * FROM work_unit_integration WHERE work_unit_id = ? ORDER BY started_at DESC, id DESC",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(map_integration).collect()
    }

    async fn get_integration_by_id(&self, id: &str) -> Result<Option<WorkUnitIntegration>> {
        sqlx::query("SELECT * FROM work_unit_integration WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .map(map_integration)
            .transpose()
    }

    async fn get_integration_by_idempotency(
        &self,
        task_id: &str,
        key: &str,
    ) -> Result<Option<WorkUnitIntegration>> {
        sqlx::query(
            "SELECT * FROM work_unit_integration WHERE task_id = ? AND operation_idempotency_key = ?",
        )
        .bind(task_id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await?
        .map(map_integration)
        .transpose()
    }

    async fn begin_integration(
        &self,
        input: CreateWorkUnitIntegration,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnitIntegration>> {
        begin_integration_inner(self, input, None, event_input, false)
            .await
            .map(|(write, _)| write)
    }

    async fn get_auto_integration_receipt_by_key(
        &self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<Option<WorkUnitAutoIntegrationReceipt>> {
        sqlx::query(
            "SELECT * FROM work_unit_auto_integration_receipt
             WHERE task_id = ? AND idempotency_key = ?",
        )
        .bind(task_id)
        .bind(idempotency_key)
        .fetch_optional(&self.pool)
        .await?
        .map(map_auto_integration_receipt)
        .transpose()
    }

    async fn get_auto_integration_receipt_for_result(
        &self,
        task_id: &str,
        work_unit_id: &str,
        execution_id: &str,
    ) -> Result<Option<WorkUnitAutoIntegrationReceipt>> {
        sqlx::query(
            "SELECT * FROM work_unit_auto_integration_receipt
             WHERE task_id = ? AND work_unit_id = ? AND execution_id = ?",
        )
        .bind(task_id)
        .bind(work_unit_id)
        .bind(execution_id)
        .fetch_optional(&self.pool)
        .await?
        .map(map_auto_integration_receipt)
        .transpose()
    }

    async fn get_running_auto_integration_receipt_for_work_unit(
        &self,
        task_id: &str,
        work_unit_id: &str,
    ) -> Result<Option<WorkUnitAutoIntegrationReceipt>> {
        sqlx::query(
            "SELECT * FROM work_unit_auto_integration_receipt
             WHERE task_id = ? AND work_unit_id = ? AND state = 'running'
             ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(task_id)
        .bind(work_unit_id)
        .fetch_optional(&self.pool)
        .await?
        .map(map_auto_integration_receipt)
        .transpose()
    }

    async fn automatic_integration_receipt_authority_is_current(
        &self,
        receipt: &WorkUnitAutoIntegrationReceipt,
    ) -> Result<bool> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let authorized: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1
                FROM work_unit work_unit
                JOIN task task ON task.id = work_unit.task_id AND task.deleted_at IS NULL
                JOIN task_dispatch dispatch ON dispatch.task_id = work_unit.task_id
                JOIN task_lifecycle lifecycle ON lifecycle.task_id = work_unit.task_id
                JOIN task_coordination coordination ON coordination.task_id = work_unit.task_id
                JOIN project_member member
                  ON member.project_id = task.project_id
                 AND member.user_id = ?
                 AND member.role IN ('owner', 'admin', 'member')
                JOIN execution execution
                  ON execution.id = ? AND execution.task_id = work_unit.task_id
                 AND execution.work_unit_id = work_unit.id
                 AND execution.work_unit_version = work_unit.version - 1
                 AND execution.status = 'completed'
                WHERE work_unit.id = ? AND work_unit.task_id = ?
                  AND work_unit.status = 'completed' AND work_unit.requires_integration = 1
                  AND work_unit.version = ?
                  AND dispatch.state = 'running'
                  AND dispatch.requested_by_kind = 'human'
                  AND dispatch.requested_by_id = ?
                  AND lifecycle.state IN ('backlog', 'ready', 'active')
                  AND coordination.mode = 'prepare_and_execute'
                  AND coordination.revoked_at IS NULL AND coordination.team_stale = 0
                  AND coordination.authorization_version = ?
                  AND coordination.team_digest = ? AND coordination.envelope_digest = ?
                  AND (
                      EXISTS (
                          SELECT 1 FROM execution_repository_result result
                          WHERE result.execution_id = execution.id
                            AND result.task_id = execution.task_id
                            AND result.after_sha IS NOT NULL
                      )
                      OR (execution.workspace_id IS NOT NULL AND execution.after_sha IS NOT NULL)
                  )
             )",
        )
        .bind(&receipt.caller_user_id)
        .bind(&receipt.execution_id)
        .bind(&receipt.work_unit_id)
        .bind(&receipt.task_id)
        .bind(receipt.work_unit_version)
        .bind(&receipt.caller_user_id)
        .bind(receipt.authorization_version)
        .bind(&receipt.team_digest)
        .bind(&receipt.envelope_digest)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(authorized)
    }

    async fn begin_automatic_integration(
        &self,
        input: CreateWorkUnitIntegration,
        admission: AdmitWorkUnitAutoIntegration,
        event_input: CreateDomainEvent,
    ) -> Result<AutomaticWorkUnitIntegrationWrite> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        validate_auto_integration_admission(&mut tx, &input, &admission).await?;
        let existing_success: Option<WorkUnitIntegration> = sqlx::query(
            "SELECT * FROM work_unit_integration
             WHERE task_id = ? AND work_unit_id = ? AND execution_id = ?
               AND source_workspace_id = ? AND source_sha = ?
               AND outcome = 'success'
             ORDER BY started_at DESC, id DESC LIMIT 1",
        )
        .bind(&input.task_id)
        .bind(&input.work_unit_id)
        .bind(&input.execution_id)
        .bind(&input.source_workspace_id)
        .bind(&input.source_sha)
        .fetch_optional(&mut *tx)
        .await?
        .map(map_integration)
        .transpose()?;
        if let Some(existing) = existing_success {
            // A concurrent manual integration already materialized this exact
            // result. Reuse it without a second Git effect, parent row, or
            // success event, and terminalize the auto receipt as succeeded.
            insert_auto_integration_receipt_row(
                &mut tx,
                &admission,
                Some(&existing.id),
                WorkUnitAutoIntegrationState::Succeeded,
                None,
                None,
                &admission.created_at,
            )
            .await?;
            tx.commit().await?;
            return Err(DbError::WorkUnitIntegrationAlreadySucceeded);
        }
        let other_running: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM work_unit_integration
                WHERE task_id = ? AND outcome = 'running'
            )",
        )
        .bind(&input.task_id)
        .fetch_one(&mut *tx)
        .await?;
        if other_running {
            // The Task's active-integration slot is busy. Do not write a
            // receipt: this is retryable and must not become a permanent
            // automatic failure.
            return Err(DbError::TaskIntegrationOperationBusy);
        }
        sqlx::query(
            "INSERT INTO work_unit_integration (
                 id, task_id, work_unit_id, execution_id, source_workspace_id,
                 source_branch, source_sha, target_workspace_id, target_branch,
                 target_before_sha, operation_idempotency_key, outcome,
                 conflict_metadata_json, version, started_at, finished_at,
                 created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'running', NULL, 1, ?, NULL, ?, ?)",
        )
        .bind(&input.id)
        .bind(&input.task_id)
        .bind(&input.work_unit_id)
        .bind(&input.execution_id)
        .bind(&input.source_workspace_id)
        .bind(&input.source_branch)
        .bind(&input.source_sha)
        .bind(&input.target_workspace_id)
        .bind(&input.target_branch)
        .bind(&input.target_before_sha)
        .bind(&input.operation_idempotency_key)
        .bind(&input.started_at)
        .bind(&input.created_at)
        .bind(&input.created_at)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
        insert_auto_integration_receipt_row(
            &mut tx,
            &admission,
            Some(&input.id),
            WorkUnitAutoIntegrationState::Running,
            None,
            None,
            &input.created_at,
        )
        .await?;
        let event = append_event(self, &mut tx, &event_input).await?;
        let record = map_integration(
            sqlx::query("SELECT * FROM work_unit_integration WHERE id = ?")
                .bind(&input.id)
                .fetch_one(&mut *tx)
                .await?,
        )?;
        let receipt = sqlx::query(
            "SELECT * FROM work_unit_auto_integration_receipt
             WHERE task_id = ? AND idempotency_key = ?",
        )
        .bind(&admission.task_id)
        .bind(&admission.idempotency_key)
        .fetch_one(&mut *tx)
        .await
        .map_err(DbError::from)
        .and_then(map_auto_integration_receipt)?;
        tx.commit().await?;
        Ok(AutomaticWorkUnitIntegrationWrite {
            integration: CollaborationWrite { record, event },
            receipt,
        })
    }

    async fn record_auto_integration_failure(
        &self,
        admission: AdmitWorkUnitAutoIntegration,
        failure_code: &str,
        failure_message: &str,
        finished_at: &str,
    ) -> Result<WorkUnitAutoIntegrationReceipt> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        if let Some(existing) = sqlx::query(
            "SELECT * FROM work_unit_auto_integration_receipt
             WHERE task_id = ? AND idempotency_key = ?",
        )
        .bind(&admission.task_id)
        .bind(&admission.idempotency_key)
        .fetch_optional(&mut *tx)
        .await?
        .map(map_auto_integration_receipt)
        .transpose()?
        {
            tx.commit().await?;
            return Ok(existing);
        }
        if admission.source.kind == WorkUnitAutoIntegrationSourceKind::RangeCorrection
            && !validate_range_correction_source(&mut tx, &admission).await?
        {
            return Err(DbError::VersionConflict);
        }
        insert_auto_integration_receipt_row(
            &mut tx,
            &admission,
            None,
            WorkUnitAutoIntegrationState::Failed,
            Some(failure_code),
            Some(failure_message),
            finished_at,
        )
        .await?;
        let receipt = sqlx::query(
            "SELECT * FROM work_unit_auto_integration_receipt
             WHERE task_id = ? AND idempotency_key = ?",
        )
        .bind(&admission.task_id)
        .bind(&admission.idempotency_key)
        .fetch_one(&mut *tx)
        .await
        .map_err(DbError::from)
        .and_then(map_auto_integration_receipt)?;
        tx.commit().await?;
        Ok(receipt)
    }

    async fn finish_auto_integration_receipt(
        &self,
        input: FinishWorkUnitAutoIntegration,
    ) -> Result<WorkUnitAutoIntegrationReceipt> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "UPDATE work_unit_auto_integration_receipt
             SET state = ?, failure_code = ?, failure_message = ?,
                 finished_at = ?, updated_at = ?
             WHERE task_id = ? AND idempotency_key = ? AND state = 'running'",
        )
        .bind(input.state.to_string())
        .bind(input.failure_code.as_deref())
        .bind(input.failure_message.as_deref())
        .bind(&input.finished_at)
        .bind(&input.finished_at)
        .bind(&input.task_id)
        .bind(&input.idempotency_key)
        .execute(&mut *tx)
        .await?;
        let receipt = sqlx::query(
            "SELECT * FROM work_unit_auto_integration_receipt
             WHERE task_id = ? AND idempotency_key = ?",
        )
        .bind(&input.task_id)
        .bind(&input.idempotency_key)
        .fetch_optional(&mut *tx)
        .await?
        .map(map_auto_integration_receipt)
        .transpose()?
        .ok_or(DbError::NotFound)?;
        tx.commit().await?;
        Ok(receipt)
    }

    async fn record_integration(
        &self,
        input: RecordWorkUnitIntegration,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<WorkUnitIntegration>> {
        let after_sha = if input.outcome == WorkUnitIntegrationOutcome::Success {
            input.target_after_sha.as_deref()
        } else {
            None
        };
        let finished_at = input.finished_at.clone();
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "UPDATE work_unit_integration SET outcome = ?, target_after_sha = ?,
                 conflict_metadata_json = ?, finished_at = ?, version = version + 1,
                 updated_at = ?
             WHERE id = ? AND version = ? AND outcome = 'running'",
        )
        .bind(input.outcome.to_string())
        .bind(after_sha)
        .bind(input.conflict_metadata_json.as_deref())
        .bind(&finished_at)
        .bind(&input.updated_at)
        .bind(&input.id)
        .bind(input.expected_version)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
        if result.rows_affected() == 0 {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM work_unit_integration WHERE id = ?)",
            )
            .bind(&input.id)
            .fetch_one(&mut *tx)
            .await?;
            return if exists {
                Err(DbError::VersionConflict)
            } else {
                Err(DbError::NotFound)
            };
        }
        let event = append_event(self, &mut tx, &event_input).await?;
        let record = map_integration(
            sqlx::query("SELECT * FROM work_unit_integration WHERE id = ?")
                .bind(&input.id)
                .fetch_one(&mut *tx)
                .await?,
        )?;
        tx.commit().await?;
        Ok(CollaborationWrite { record, event })
    }
}

async fn begin_integration_inner(
    db: &SqliteDb,
    input: CreateWorkUnitIntegration,
    admission: Option<AdmitWorkUnitAutoIntegration>,
    event_input: CreateDomainEvent,
    immediate: bool,
) -> Result<(
    CollaborationWrite<WorkUnitIntegration>,
    Option<WorkUnitAutoIntegrationReceipt>,
)> {
    let mut tx = if immediate {
        db.pool.begin_with("BEGIN IMMEDIATE").await?
    } else {
        db.pool.begin().await?
    };
    if let Some(admission) = admission.as_ref() {
        validate_auto_integration_admission(&mut tx, &input, admission).await?;
    }
    sqlx::query(
        "INSERT INTO work_unit_integration (
             id, task_id, work_unit_id, execution_id, source_workspace_id,
             source_branch, source_sha, target_workspace_id, target_branch,
             target_before_sha, operation_idempotency_key, outcome,
             conflict_metadata_json, version, started_at, finished_at,
             created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'running', NULL, 1, ?, NULL, ?, ?)",
    )
    .bind(&input.id)
    .bind(&input.task_id)
    .bind(&input.work_unit_id)
    .bind(&input.execution_id)
    .bind(&input.source_workspace_id)
    .bind(&input.source_branch)
    .bind(&input.source_sha)
    .bind(&input.target_workspace_id)
    .bind(&input.target_branch)
    .bind(&input.target_before_sha)
    .bind(&input.operation_idempotency_key)
    .bind(&input.started_at)
    .bind(&input.created_at)
    .bind(&input.created_at)
    .execute(&mut *tx)
    .await
    .map_err(work_unit_write_error)?;
    let receipt = if let Some(admission) = admission.as_ref() {
        insert_auto_integration_receipt_row(
            &mut tx,
            admission,
            Some(&input.id),
            WorkUnitAutoIntegrationState::Running,
            None,
            None,
            &input.created_at,
        )
        .await?;
        Some(
            sqlx::query(
                "SELECT * FROM work_unit_auto_integration_receipt
                 WHERE task_id = ? AND idempotency_key = ?",
            )
            .bind(&admission.task_id)
            .bind(&admission.idempotency_key)
            .fetch_one(&mut *tx)
            .await
            .map_err(DbError::from)
            .and_then(map_auto_integration_receipt)?,
        )
    } else {
        None
    };
    let event = append_event(db, &mut tx, &event_input).await?;
    let record = map_integration(
        sqlx::query("SELECT * FROM work_unit_integration WHERE id = ?")
            .bind(&input.id)
            .fetch_one(&mut *tx)
            .await?,
    )?;
    tx.commit().await?;
    Ok((CollaborationWrite { record, event }, receipt))
}

async fn insert_auto_integration_receipt_row(
    tx: &mut Transaction<'_, Sqlite>,
    admission: &AdmitWorkUnitAutoIntegration,
    work_unit_integration_id: Option<&str>,
    state: WorkUnitAutoIntegrationState,
    failure_code: Option<&str>,
    failure_message: Option<&str>,
    updated_at: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO work_unit_auto_integration_receipt (
             id, task_id, work_unit_id, work_unit_version, execution_id,
             work_unit_integration_id, idempotency_key, source_kind, source_id,
             source_version, source_digest, plan_artifact_id, plan_digest,
             authorization_binding_id, authorization_version, team_digest,
             envelope_digest, caller_user_id, dispatch_version, lifecycle_version,
             lifecycle_state, state, failure_code, failure_message, created_at,
             updated_at, finished_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                   ?, ?, ?, ?, ?, ?)",
    )
    .bind(&admission.receipt_id)
    .bind(&admission.task_id)
    .bind(&admission.work_unit_id)
    .bind(admission.work_unit_version)
    .bind(&admission.execution_id)
    .bind(work_unit_integration_id)
    .bind(&admission.idempotency_key)
    .bind(admission.source.kind.to_string())
    .bind(&admission.source.id)
    .bind(admission.source.version)
    .bind(&admission.source.digest)
    .bind(admission.source.plan_artifact_id.as_deref())
    .bind(admission.source.plan_digest.as_deref())
    .bind(admission.source.authorization_binding_id.as_deref())
    .bind(admission.authorization_version)
    .bind(&admission.team_digest)
    .bind(&admission.envelope_digest)
    .bind(&admission.caller_user_id)
    .bind(admission.dispatch_version)
    .bind(admission.lifecycle_version)
    .bind(&admission.lifecycle_state)
    .bind(state.to_string())
    .bind(failure_code)
    .bind(failure_message)
    .bind(&admission.created_at)
    .bind(updated_at)
    .bind((state != WorkUnitAutoIntegrationState::Running).then_some(updated_at))
    .execute(&mut **tx)
    .await
    .map_err(work_unit_write_error)?;
    Ok(())
}

type RangeCorrectionAuthor = (String, Option<String>, Option<String>, Option<String>);

async fn range_correction_primary_author(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: &str,
    finding_id: &str,
) -> Result<Option<RangeCorrectionAuthor>> {
    sqlx::query_as(
        "SELECT location.attributed_work_unit_id,
                location.attributed_execution_id,
                location.attributed_actor_kind,
                location.attributed_actor_id
         FROM review_finding_location location
         LEFT JOIN work_unit_repository_integration integration
           ON integration.id = location.attributed_integration_id
          AND integration.task_id = location.task_id
         WHERE location.finding_id = ? AND location.task_id = ?
           AND location.attribution_kind = 'work_unit'
           AND location.attributed_work_unit_id IS NOT NULL
         ORDER BY location.attributed_line_count DESC,
                  COALESCE(integration.started_at, '') DESC,
                  COALESCE(location.attributed_integration_id, '') DESC,
                  location.ordinal
         LIMIT 1",
    )
    .bind(finding_id)
    .bind(task_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(DbError::from)
}

/// Persist or revalidate one exact range-correction source inside the same
/// `BEGIN IMMEDIATE` transaction that admits its automatic integration. The
/// source is never inferred from the latest Execution: report, triage, rework
/// round, links, primary attributed author, repository and base are all read
/// back from their immutable rows.
async fn validate_range_correction_source(
    tx: &mut Transaction<'_, Sqlite>,
    admission: &AdmitWorkUnitAutoIntegration,
) -> Result<bool> {
    let Some(source) = admission.source.range_correction.as_ref() else {
        return Ok(false);
    };
    if source.id != admission.source.id
        || source.task_id != admission.task_id
        || source.work_unit_id != admission.work_unit_id
        || source.work_unit_version != admission.work_unit_version
        || Some(source.rework_round) != admission.source.version
        || source.source_digest != admission.source.digest
        || source.canonical_digest().map_err(DbError::Check)? != source.source_digest
    {
        return Ok(false);
    }
    let report: Option<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT task_id, repo_id, report_digest, checkpoint_id, range_id
         FROM review_range_report WHERE report_artifact_id = ?",
    )
    .bind(&source.report_artifact_id)
    .fetch_optional(&mut **tx)
    .await?;
    if report
        != Some((
            source.task_id.clone(),
            source.repo_id.clone(),
            source.report_digest.clone(),
            source.checkpoint_id.clone(),
            source.range_id.clone(),
        ))
    {
        return Ok(false);
    }
    let round: Option<(String, String, i64, String)> = sqlx::query_as(
        "SELECT task_id, report_artifact_id, round, idempotency_key
         FROM review_rework_round WHERE report_artifact_id = ?",
    )
    .bind(&source.report_artifact_id)
    .fetch_optional(&mut **tx)
    .await?;
    if round
        != Some((
            source.task_id.clone(),
            source.report_artifact_id.clone(),
            source.rework_round,
            source.rework_idempotency_key.clone(),
        ))
    {
        return Ok(false);
    }
    let mut expected_findings = source.finding_ids.clone();
    expected_findings.sort();
    expected_findings.dedup();
    if expected_findings.is_empty() || expected_findings != source.finding_ids {
        return Ok(false);
    }
    let links: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT finding_id, repo_id, report_artifact_id, base_commit
         FROM review_correction_link
         WHERE task_id = ? AND correction_work_unit_id = ?
         ORDER BY finding_id",
    )
    .bind(&source.task_id)
    .bind(&source.work_unit_id)
    .fetch_all(&mut **tx)
    .await?;
    if links.len() != expected_findings.len()
        || links.iter().zip(expected_findings.iter()).any(
            |((finding_id, repo_id, report_id, base_commit), expected)| {
                finding_id != expected
                    || repo_id != &source.repo_id
                    || report_id != &source.report_artifact_id
                    || base_commit != &source.base_commit
            },
        )
    {
        return Ok(false);
    }
    let triage: Option<(String, String, i64)> = sqlx::query_as(
        "SELECT decision_digest, execution_id, authorization_version
         FROM task_review_triage
         WHERE review_report_artifact_id = ? AND task_id = ?",
    )
    .bind(&source.report_artifact_id)
    .bind(&source.task_id)
    .fetch_optional(&mut **tx)
    .await?;
    match (triage, source.triage_decision_digest.as_ref()) {
        (None, None) => {}
        (Some((decision_digest, execution_id, authorization_version)), Some(expected_digest))
            if decision_digest == *expected_digest
                && source.triage_execution_id.as_deref() == Some(execution_id.as_str())
                && Some(authorization_version) == source.triage_authorization_version =>
        {
            let triaged: i64 = sqlx::query_scalar(
                "SELECT COUNT(DISTINCT finding_id)
                 FROM review_finding_triage
                 WHERE report_artifact_id = ? AND task_id = ?
                   AND execution_id = ? AND authorization_version = ?
                   AND finding_id IN (SELECT value FROM json_each(?))",
            )
            .bind(&source.report_artifact_id)
            .bind(&source.task_id)
            .bind(source.triage_execution_id.as_deref())
            .bind(source.triage_authorization_version)
            .bind(serde_json::to_string(&expected_findings).map_err(|error| {
                DbError::Check(format!(
                    "range correction source findings could not be encoded: {error}"
                ))
            })?)
            .fetch_one(&mut **tx)
            .await?;
            if triaged != expected_findings.len() as i64 {
                return Ok(false);
            }
        }
        _ => return Ok(false),
    }
    let mut authors = BTreeSet::new();
    for finding_id in &expected_findings {
        if let Some(author) =
            range_correction_primary_author(tx, &source.task_id, finding_id).await?
        {
            authors.insert(author);
        }
    }
    if authors.len() > 1 {
        return Ok(false);
    }
    let expected_author = authors
        .into_iter()
        .next()
        .unwrap_or((String::new(), None, None, None));
    let actual_author = (
        source.author_work_unit_id.clone().unwrap_or_default(),
        source.author_execution_id.clone(),
        source.author_actor_kind.clone(),
        source.author_actor_id.clone(),
    );
    if expected_author != actual_author {
        return Ok(false);
    }
    let finding_ids_json = serde_json::to_string(&expected_findings).map_err(|error| {
        DbError::Check(format!(
            "range correction source findings could not be encoded: {error}"
        ))
    })?;
    let existing = sqlx::query(
        "SELECT id, task_id, work_unit_version, report_artifact_id, report_digest,
                checkpoint_id, range_id, triage_decision_digest, triage_execution_id,
                triage_authorization_version, rework_round, rework_idempotency_key,
                author_work_unit_id, author_execution_id, author_actor_kind,
                author_actor_id, repo_id, base_commit, finding_ids_json, source_digest
         FROM work_unit_range_correction_source
         WHERE task_id = ? AND work_unit_id = ?",
    )
    .bind(&source.task_id)
    .bind(&source.work_unit_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(row) = existing {
        return Ok(row.try_get::<String, _>("id")? == source.id
            && row.try_get::<String, _>("task_id")? == source.task_id
            && row.try_get::<i64, _>("work_unit_version")? == source.work_unit_version
            && row.try_get::<String, _>("report_artifact_id")? == source.report_artifact_id
            && row.try_get::<String, _>("report_digest")? == source.report_digest
            && row.try_get::<String, _>("checkpoint_id")? == source.checkpoint_id
            && row.try_get::<String, _>("range_id")? == source.range_id
            && row.try_get::<Option<String>, _>("triage_decision_digest")?
                == source.triage_decision_digest
            && row.try_get::<Option<String>, _>("triage_execution_id")?
                == source.triage_execution_id
            && row.try_get::<Option<i64>, _>("triage_authorization_version")?
                == source.triage_authorization_version
            && row.try_get::<i64, _>("rework_round")? == source.rework_round
            && row.try_get::<String, _>("rework_idempotency_key")?
                == source.rework_idempotency_key
            && row.try_get::<Option<String>, _>("author_work_unit_id")?
                == source.author_work_unit_id
            && row.try_get::<Option<String>, _>("author_execution_id")?
                == source.author_execution_id
            && row.try_get::<Option<String>, _>("author_actor_kind")? == source.author_actor_kind
            && row.try_get::<Option<String>, _>("author_actor_id")? == source.author_actor_id
            && row.try_get::<String, _>("repo_id")? == source.repo_id
            && row.try_get::<String, _>("base_commit")? == source.base_commit
            && row.try_get::<String, _>("finding_ids_json")? == finding_ids_json
            && row.try_get::<String, _>("source_digest")? == source.source_digest);
    }
    sqlx::query(
        "INSERT INTO work_unit_range_correction_source (
             id, task_id, work_unit_id, work_unit_version, report_artifact_id,
             report_digest, checkpoint_id, range_id, triage_decision_digest,
             triage_execution_id, triage_authorization_version, rework_round,
             rework_idempotency_key, author_work_unit_id, author_execution_id,
             author_actor_kind, author_actor_id, repo_id, base_commit,
             finding_ids_json, source_digest, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&source.id)
    .bind(&source.task_id)
    .bind(&source.work_unit_id)
    .bind(source.work_unit_version)
    .bind(&source.report_artifact_id)
    .bind(&source.report_digest)
    .bind(&source.checkpoint_id)
    .bind(&source.range_id)
    .bind(source.triage_decision_digest.as_deref())
    .bind(source.triage_execution_id.as_deref())
    .bind(source.triage_authorization_version)
    .bind(source.rework_round)
    .bind(&source.rework_idempotency_key)
    .bind(source.author_work_unit_id.as_deref())
    .bind(source.author_execution_id.as_deref())
    .bind(source.author_actor_kind.as_deref())
    .bind(source.author_actor_id.as_deref())
    .bind(&source.repo_id)
    .bind(&source.base_commit)
    .bind(finding_ids_json)
    .bind(&source.source_digest)
    .bind(&source.created_at)
    .execute(&mut **tx)
    .await
    .map_err(work_unit_write_error)?;
    Ok(true)
}

async fn validate_auto_integration_admission(
    tx: &mut Transaction<'_, Sqlite>,
    input: &CreateWorkUnitIntegration,
    admission: &AdmitWorkUnitAutoIntegration,
) -> Result<()> {
    if admission.task_id != input.task_id
        || admission.work_unit_id != input.work_unit_id
        || admission.execution_id != input.execution_id
        || admission.idempotency_key != input.operation_idempotency_key
    {
        return Err(DbError::IdempotencyConflict);
    }
    let exact: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1
            FROM work_unit work_unit
            JOIN task task ON task.id = work_unit.task_id AND task.deleted_at IS NULL
            JOIN task_dispatch dispatch ON dispatch.task_id = work_unit.task_id
            JOIN task_lifecycle lifecycle ON lifecycle.task_id = work_unit.task_id
            JOIN task_coordination coordination ON coordination.task_id = work_unit.task_id
            JOIN project_member member
              ON member.project_id = task.project_id AND member.user_id = ?
             AND member.role IN ('owner', 'admin', 'member')
            JOIN execution execution
              ON execution.id = ? AND execution.task_id = work_unit.task_id
             AND execution.work_unit_id = work_unit.id
             AND execution.work_unit_version = work_unit.version - 1
             AND execution.status = 'completed'
            WHERE work_unit.id = ? AND work_unit.task_id = ?
              AND work_unit.status = 'completed' AND work_unit.requires_integration = 1
              AND work_unit.version = ?
              AND dispatch.state = 'running' AND dispatch.version = ?
              AND dispatch.requested_by_kind = 'human'
              AND dispatch.requested_by_id = ?
              AND lifecycle.state = ?
              AND lifecycle.state IN ('backlog', 'ready', 'active')
              AND lifecycle.version = ?
              AND coordination.mode = 'prepare_and_execute'
              AND coordination.revoked_at IS NULL AND coordination.team_stale = 0
              AND coordination.authorization_version = ?
              AND coordination.team_digest = ? AND coordination.envelope_digest = ?
              AND ? = 1 AND ? = 1
              AND (
                  EXISTS (
                      SELECT 1 FROM execution_repository_result result
                      WHERE result.execution_id = execution.id
                        AND result.task_id = execution.task_id
                        AND result.after_sha IS NOT NULL
                  )
                  OR (execution.workspace_id IS NOT NULL AND execution.after_sha IS NOT NULL)
              )
              AND (
                  SELECT COUNT(*) FROM execution exact_result
                  WHERE exact_result.task_id = work_unit.task_id
                    AND exact_result.work_unit_id = work_unit.id
                    AND exact_result.work_unit_version = work_unit.version - 1
                    AND exact_result.status = 'completed'
              ) = 1
         )",
    )
    .bind(&admission.caller_user_id)
    .bind(&admission.execution_id)
    .bind(&admission.work_unit_id)
    .bind(&admission.task_id)
    .bind(admission.work_unit_version)
    .bind(admission.dispatch_version)
    .bind(&admission.caller_user_id)
    .bind(&admission.lifecycle_state)
    .bind(admission.lifecycle_version)
    .bind(admission.authorization_version)
    .bind(&admission.team_digest)
    .bind(&admission.envelope_digest)
    .bind(i64::from(admission.envelope_allows_repository_write))
    .bind(i64::from(admission.envelope_allows_integration))
    .fetch_one(&mut **tx)
    .await?;
    if !exact {
        return Err(DbError::VersionConflict);
    }
    let source_matches = match admission.source.kind {
        WorkUnitAutoIntegrationSourceKind::PlanMaterialization => {
            let plan_artifact_id = admission.source.plan_artifact_id.as_deref();
            let plan_digest = admission.source.plan_digest.as_deref();
            let binding_id = admission.source.authorization_binding_id.as_deref();
            if plan_artifact_id.is_none() || plan_digest.is_none() {
                return Err(DbError::Check(
                    "plan auto-integration source requires its exact plan Artifact".to_owned(),
                ));
            }
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(
                    SELECT 1
                    FROM task_coordination_materialization materialization
                    JOIN task_coordination_plan plan
                      ON plan.artifact_id = materialization.plan_artifact_id
                     AND plan.task_id = materialization.task_id
                    JOIN artifact artifact
                      ON artifact.id = plan.artifact_id AND artifact.task_id = plan.task_id
                    WHERE materialization.id = ? AND materialization.task_id = ?
                      AND materialization.authorization_version = ?
                      AND materialization.plan_artifact_id = ?
                      AND materialization.plan_digest = ?
                      AND materialization.receipt_digest = ?
                      AND plan.version = ?
                      AND plan.plan_digest = materialization.plan_digest
                      AND plan.state = 'materialized'
                      AND artifact.kind = 'work_unit_plan'
                      AND artifact.digest = materialization.plan_digest
                      AND EXISTS (
                          SELECT 1 FROM json_each(materialization.work_unit_ids_json) member
                          WHERE member.value = ?
                      )
                      AND (
                          (? IS NULL AND plan.authorization_version = materialization.authorization_version)
                          OR (? IS NOT NULL
                              AND plan.authorization_version != materialization.authorization_version
                              AND EXISTS (
                                  SELECT 1 FROM task_coordination_plan_authorization_binding binding
                                  WHERE binding.id = ? AND binding.task_id = materialization.task_id
                                    AND binding.plan_artifact_id = materialization.plan_artifact_id
                                    AND binding.plan_request_id = materialization.request_id
                                    AND binding.plan_request_id = plan.request_id
                                    AND binding.plan_digest = materialization.plan_digest
                                    AND binding.plan_version + 1 = plan.version
                                    AND binding.plan_authorization_version = plan.authorization_version
                                    AND binding.authorization_version = materialization.authorization_version
                                    AND binding.team_digest = ? AND binding.envelope_digest = ?
                              )
                          )
                      )
                )",
            )
            .bind(&admission.source.id)
            .bind(&admission.task_id)
            .bind(admission.authorization_version)
            .bind(plan_artifact_id)
            .bind(plan_digest)
            .bind(&admission.source.digest)
            .bind(admission.source.version)
            .bind(&admission.work_unit_id)
            .bind(binding_id)
            .bind(binding_id)
            .bind(binding_id)
            .bind(&admission.team_digest)
            .bind(&admission.envelope_digest)
            .fetch_one(&mut **tx)
            .await?
        }
        WorkUnitAutoIntegrationSourceKind::QualityRequest => {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(
                    SELECT 1 FROM task_quality_request quality
                    WHERE quality.id = ? AND quality.task_id = ?
                      AND quality.work_unit_id = ?
                      AND quality.version = ?
                      AND quality.request_digest = ?
                      AND quality.state IN ('work_created', 'running', 'resolved')
                )",
            )
            .bind(&admission.source.id)
            .bind(&admission.task_id)
            .bind(&admission.work_unit_id)
            .bind(admission.source.version)
            .bind(&admission.source.digest)
            .fetch_one(&mut **tx)
            .await?
        }
        WorkUnitAutoIntegrationSourceKind::ReworkIntent => {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(
                    SELECT 1 FROM task_rework_automation_intent intent
                    WHERE intent.id = ? AND intent.task_id = ?
                      AND intent.state = 'completed'
                      AND (intent.correction_work_unit_id = ?
                           OR intent.review_work_unit_id = ?)
                      AND intent.rework_round = ?
                )",
            )
            .bind(&admission.source.id)
            .bind(&admission.task_id)
            .bind(&admission.work_unit_id)
            .bind(&admission.work_unit_id)
            .bind(admission.source.version)
            .fetch_one(&mut **tx)
            .await?
        }
        WorkUnitAutoIntegrationSourceKind::RangeCorrection => {
            validate_range_correction_source(tx, admission).await?
        }
    };
    if !source_matches {
        return Err(DbError::VersionConflict);
    }
    // Resolve the complete provenance set exactly once, inside this admission
    // transaction. A delivery correction may legitimately be linked by both a
    // quality request and the completed automatic-rework intent; in that case
    // the selected source is the rework intent and every linked quality row
    // must prove the same ReviewReport and correction WorkUnit. Unrelated
    // extra origins fail closed.
    let linked_quality: Vec<(String, i64, String, String, String, String, String)> =
        sqlx::query_as(
            "SELECT id, version, request_digest, source_kind, source_id, category,
                    source_digest
             FROM task_quality_request
             WHERE task_id = ? AND work_unit_id = ?
               AND state IN ('work_created', 'running', 'resolved')
             ORDER BY created_at, id",
        )
        .bind(&admission.task_id)
        .bind(&admission.work_unit_id)
        .fetch_all(&mut **tx)
        .await?;
    let completed_rework_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM task_rework_automation_intent
         WHERE task_id = ? AND state = 'completed'
           AND (correction_work_unit_id = ? OR review_work_unit_id = ?)",
    )
    .bind(&admission.task_id)
    .bind(&admission.work_unit_id)
    .bind(&admission.work_unit_id)
    .fetch_one(&mut **tx)
    .await?;
    match admission.source.kind {
        WorkUnitAutoIntegrationSourceKind::PlanMaterialization => {
            if !linked_quality.is_empty() || completed_rework_count != 0 {
                return Err(DbError::VersionConflict);
            }
        }
        WorkUnitAutoIntegrationSourceKind::QualityRequest => {
            if linked_quality.len() != 1 || completed_rework_count != 0 {
                return Err(DbError::VersionConflict);
            }
            let (id, version, request_digest, _, _, _, _) = &linked_quality[0];
            if id != &admission.source.id
                || Some(*version) != admission.source.version
                || request_digest != &admission.source.digest
            {
                return Err(DbError::VersionConflict);
            }
        }
        WorkUnitAutoIntegrationSourceKind::ReworkIntent => {
            if linked_quality.len() > 1 || completed_rework_count != 1 {
                return Err(DbError::VersionConflict);
            }
            type ReworkIntentRow = (String, String, i64, String, Option<String>, Option<String>);
            let intent: Option<ReworkIntentRow> = sqlx::query_as(
                "SELECT review_report_artifact_id, reviewed_work_unit_id,
                            rework_round, idempotency_key, correction_work_unit_id,
                            review_work_unit_id
                     FROM task_rework_automation_intent
                     WHERE id = ? AND task_id = ? AND state = 'completed'",
            )
            .bind(&admission.source.id)
            .bind(&admission.task_id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some((
                report_id,
                reviewed_work_unit_id,
                rework_round,
                intent_key,
                correction_work_unit_id,
                _,
            )) = intent
            else {
                return Err(DbError::VersionConflict);
            };
            let coherent_quality = linked_quality.first();
            if let Some((
                _id,
                _version,
                _request_digest,
                source_kind,
                source_id,
                category,
                digest,
            )) = coherent_quality
            {
                let report_digest: Option<String> = sqlx::query_scalar(
                    "SELECT COALESCE(digest, '') FROM artifact
                     WHERE id = ? AND task_id = ? AND kind = 'review_report'",
                )
                .bind(&report_id)
                .bind(&admission.task_id)
                .fetch_optional(&mut **tx)
                .await?;
                if correction_work_unit_id.as_deref() != Some(admission.work_unit_id.as_str())
                    || source_kind.as_str() != "review_report"
                    || source_id != &report_id
                    || category.as_str() != "delivery_correction"
                    || report_digest.as_deref() != Some(digest.as_str())
                {
                    return Err(DbError::VersionConflict);
                }
            }
            let expected_digest = hex::encode(Sha256::digest(
                serde_json::to_vec(&serde_json::json!({
                    "source_kind": "rework_intent",
                    "intent_id": admission.source.id,
                    "task_id": admission.task_id,
                    "review_report_artifact_id": report_id,
                    "reviewed_work_unit_id": reviewed_work_unit_id,
                    "work_unit_id": admission.work_unit_id,
                    "rework_round": rework_round,
                    "intent_idempotency_key": intent_key,
                    "coherent_quality_request_id": coherent_quality.map(|origin| origin.0.as_str()),
                    "coherent_quality_request_version": coherent_quality.map(|origin| origin.1),
                    "coherent_quality_request_digest": coherent_quality.map(|origin| origin.2.as_str()),
                }))
                .map_err(|error| {
                    DbError::Check(format!(
                        "automatic rework source digest could not be encoded: {error}"
                    ))
                })?,
            ));
            if expected_digest != admission.source.digest {
                return Err(DbError::VersionConflict);
            }
        }
        WorkUnitAutoIntegrationSourceKind::RangeCorrection => {
            if !linked_quality.is_empty() || completed_rework_count != 0 {
                return Err(DbError::VersionConflict);
            }
            let plan_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM task_coordination_materialization materialization
                 WHERE materialization.task_id = ?
                   AND EXISTS (
                       SELECT 1 FROM json_each(materialization.work_unit_ids_json) member
                       WHERE member.value = ?
                   )",
            )
            .bind(&admission.task_id)
            .bind(&admission.work_unit_id)
            .fetch_one(&mut **tx)
            .await?;
            if plan_count != 0 {
                return Err(DbError::VersionConflict);
            }
        }
    }
    Ok(())
}

fn map_auto_integration_receipt(row: SqliteRow) -> Result<WorkUnitAutoIntegrationReceipt> {
    Ok(WorkUnitAutoIntegrationReceipt {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        work_unit_id: row.try_get("work_unit_id")?,
        work_unit_version: row.try_get("work_unit_version")?,
        execution_id: row.try_get("execution_id")?,
        work_unit_integration_id: row.try_get("work_unit_integration_id")?,
        idempotency_key: row.try_get("idempotency_key")?,
        source_kind: parse_enum(row.try_get::<String, _>("source_kind")?)?,
        source_id: row.try_get("source_id")?,
        source_version: row.try_get("source_version")?,
        source_digest: row.try_get("source_digest")?,
        plan_artifact_id: row.try_get("plan_artifact_id")?,
        plan_digest: row.try_get("plan_digest")?,
        authorization_binding_id: row.try_get("authorization_binding_id")?,
        authorization_version: row.try_get("authorization_version")?,
        team_digest: row.try_get("team_digest")?,
        envelope_digest: row.try_get("envelope_digest")?,
        caller_user_id: row.try_get("caller_user_id")?,
        dispatch_version: row.try_get("dispatch_version")?,
        lifecycle_version: row.try_get("lifecycle_version")?,
        lifecycle_state: row.try_get("lifecycle_state")?,
        state: parse_enum(row.try_get::<String, _>("state")?)?,
        failure_code: row.try_get("failure_code")?,
        failure_message: row.try_get("failure_message")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

#[async_trait]
impl WorkUnitExecutionRepo for SqliteDb {
    async fn create_for_work_unit(
        &self,
        input: CreateWorkUnitExecution,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<Execution>> {
        self.create_for_work_unit_with_artifact_inputs(input, Vec::new(), event_input)
            .await
    }

    async fn create_for_work_unit_with_artifact_inputs(
        &self,
        input: CreateWorkUnitExecution,
        artifact_input_ids: Vec<String>,
        event_input: CreateDomainEvent,
    ) -> Result<CollaborationWrite<Execution>> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let review_work_unit_id = input.work_unit_id.clone();
        let started_at = input.execution.created_at.clone();
        let (execution, event) = Box::pin(insert_work_unit_execution_in_tx(
            self,
            &mut tx,
            input,
            artifact_input_ids,
            &event_input,
        ))
        .await?;
        Box::pin(super::review_range::mark_range_review_started_in_tx(
            self,
            &mut tx,
            &review_work_unit_id,
            &started_at,
        ))
        .await?;
        tx.commit().await?;
        Ok(CollaborationWrite {
            record: execution,
            event,
        })
    }

    async fn get_follow_up_execution_receipt(
        &self,
        idempotency_key: &str,
    ) -> Result<Option<FollowUpExecutionReceipt>> {
        sqlx::query(
            "SELECT idempotency_key, parent_execution_id, request_digest, execution_id
             FROM execution_follow_up_receipt WHERE idempotency_key = ?",
        )
        .bind(idempotency_key)
        .fetch_optional(&self.pool)
        .await?
        .map(|row| {
            Ok(FollowUpExecutionReceipt {
                idempotency_key: row.try_get("idempotency_key")?,
                parent_execution_id: row.try_get("parent_execution_id")?,
                request_digest: row.try_get("request_digest")?,
                execution_id: row.try_get("execution_id")?,
            })
        })
        .transpose()
    }

    async fn admit_with_lifecycle_and_artifact_inputs(
        &self,
        input: AdmitWorkUnitExecutionWithLifecycle,
        artifact_input_ids: Vec<String>,
        execution_event_input: CreateDomainEvent,
    ) -> Result<WorkUnitExecutionLifecycleWrite> {
        let admission = input.admission;
        let task_id = admission.execution.task_id.as_str();
        if let Some(receipt) = input.follow_up_receipt.as_ref() {
            if receipt.idempotency_key.trim().is_empty()
                || receipt.idempotency_key.len() > 256
                || receipt.request_digest.len() != 64
                || !receipt
                    .request_digest
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit())
                || admission.execution.parent_execution_id.as_deref()
                    != Some(receipt.parent_execution_id.as_str())
            {
                return Err(DbError::Check(
                    "follow-up receipt must bind a bounded key, digest, and exact parent"
                        .to_owned(),
                ));
            }
        }
        if admission.execution.status != ExecutionStatus::Running
            || admission.execution.actor_ref.is_none()
            || execution_event_input.event_type != "execution.started"
            || execution_event_input.entity_type != "execution"
            || execution_event_input.entity_id != admission.execution.id
            || execution_event_input.scope_type != "task"
            || execution_event_input.scope_id != task_id
        {
            return Err(DbError::Check(
                "ordinary WorkUnit admission requires one exact Running Execution and start event"
                    .to_owned(),
            ));
        }

        let transition_count = i64::try_from(input.lifecycle_transitions.len())
            .map_err(|_| DbError::Check("too many lifecycle transitions".to_owned()))?;
        if transition_count > 2 {
            return Err(DbError::Check(
                "ordinary WorkUnit admission may apply at most two lifecycle transitions"
                    .to_owned(),
            ));
        }
        let expected_final_state = if transition_count == 0 {
            crate::TaskLifecycleState::Active
        } else {
            input.lifecycle_transitions.last().unwrap().to_state
        };
        if expected_final_state != crate::TaskLifecycleState::Active {
            return Err(DbError::Check(
                "ordinary WorkUnit admission must preserve or activate TaskLifecycle".to_owned(),
            ));
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        if let Some(parent_execution_id) = input.automatic_recovery_parent_id.as_deref() {
            if input.follow_up_receipt.is_some()
                || input.clear_blocking_metadata.is_some()
                || !input.lifecycle_transitions.is_empty()
                || input.expected_lifecycle_state != crate::TaskLifecycleState::Active
                || admission.execution.parent_execution_id.as_deref() != Some(parent_execution_id)
            {
                return Err(DbError::Check(
                    "automatic recovery must admit one exact child while TaskLifecycle is Active"
                        .to_owned(),
                ));
            }
            let agent_id = admission
                .execution
                .agent_id
                .as_deref()
                .ok_or(DbError::VersionConflict)?;
            let agent_is_unpaused: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM agent_current
                    WHERE id = ? AND paused = 0
                )",
            )
            .bind(agent_id)
            .fetch_one(&mut *tx)
            .await?;
            if !agent_is_unpaused {
                return Err(DbError::VersionConflict);
            }
            let parent = sqlx::query("SELECT * FROM execution WHERE id = ?")
                .bind(parent_execution_id)
                .fetch_optional(&mut *tx)
                .await?
                .map(super::map_execution)
                .transpose()?
                .ok_or(DbError::NotFound)?;
            if parent.task_id != task_id
                || parent.work_unit_id.as_deref() != Some(admission.work_unit_id.as_str())
                || parent.work_unit_version != Some(admission.work_unit_version)
                || parent.workspace_id != admission.execution.workspace_id
                || parent.status != ExecutionStatus::Cancelled
                || parent.resume_policy != Some(crate::ResumePolicy::Auto)
                || !matches!(
                    parent.stop_reason,
                    Some(crate::StopReason::CrashRecovery | crate::StopReason::GracefulShutdown)
                )
                || parent.harness_session_id.is_none()
                || parent.harness_session_id != admission.execution.harness_session_id
                || parent.actor_ref() != admission.execution.actor_ref
            {
                return Err(DbError::VersionConflict);
            }

            let existing_child = sqlx::query(
                "SELECT * FROM execution WHERE parent_execution_id = ? ORDER BY created_at, id LIMIT 1",
            )
            .bind(parent_execution_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(super::map_execution)
            .transpose()?;
            if let Some(child) = existing_child {
                let has_start_event: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM domain_event
                        WHERE event_type = 'execution.started'
                          AND entity_type = 'execution' AND entity_id = ?
                          AND scope_type = 'task' AND scope_id = ?
                    )",
                )
                .bind(&child.id)
                .bind(task_id)
                .fetch_one(&mut *tx)
                .await?;
                let additional_children: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM execution
                        WHERE parent_execution_id = ? AND id <> ?
                    )",
                )
                .bind(parent_execution_id)
                .bind(&child.id)
                .fetch_one(&mut *tx)
                .await?;
                if !has_start_event
                    || additional_children
                    || child.task_id != task_id
                    || child.work_unit_id.as_deref() != Some(admission.work_unit_id.as_str())
                    || child.workspace_id != admission.execution.workspace_id
                    || child.harness_session_id != parent.harness_session_id
                    || child.actor_ref() != parent.actor_ref()
                {
                    return Err(DbError::VersionConflict);
                }
                tx.commit().await?;
                return Ok(WorkUnitExecutionLifecycleWrite {
                    execution: child,
                    lifecycle_events: Vec::new(),
                    execution_event: None,
                    idempotent_replay: true,
                });
            }
        }
        if let Some(receipt) = input.follow_up_receipt.as_ref() {
            let prior = sqlx::query(
                "SELECT parent_execution_id, request_digest, execution_id
                 FROM execution_follow_up_receipt WHERE idempotency_key = ?",
            )
            .bind(&receipt.idempotency_key)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(prior) = prior {
                let parent_execution_id: String = prior.try_get("parent_execution_id")?;
                let request_digest: String = prior.try_get("request_digest")?;
                let execution_id: String = prior.try_get("execution_id")?;
                if parent_execution_id != receipt.parent_execution_id
                    || request_digest != receipt.request_digest
                {
                    return Err(DbError::IdempotencyConflict);
                }
                let execution = sqlx::query(
                    "SELECT * FROM execution
                     WHERE id = ? AND parent_execution_id = ? AND task_id = ?",
                )
                .bind(&execution_id)
                .bind(&receipt.parent_execution_id)
                .bind(task_id)
                .fetch_optional(&mut *tx)
                .await?
                .map(super::map_execution)
                .transpose()?
                .ok_or_else(|| {
                    DbError::Check(
                        "follow-up receipt does not resolve to its exact child Execution"
                            .to_owned(),
                    )
                })?;
                let has_start_event: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM domain_event
                        WHERE event_type = 'execution.started'
                          AND entity_type = 'execution' AND entity_id = ?
                          AND scope_type = 'task' AND scope_id = ?
                    )",
                )
                .bind(&execution.id)
                .bind(task_id)
                .fetch_one(&mut *tx)
                .await?;
                if !has_start_event {
                    return Err(DbError::Check(
                        "follow-up receipt child has no durable start event".to_owned(),
                    ));
                }
                tx.commit().await?;
                return Ok(WorkUnitExecutionLifecycleWrite {
                    execution,
                    lifecycle_events: Vec::new(),
                    execution_event: None,
                    idempotent_replay: true,
                });
            }
        }
        // A quota failure is one continuation source, regardless of whether
        // its automatic wake or an explicit Human probe wins admission.
        // Receipt replays above remain valid; a different key cannot fork it.
        if let Some(receipt) = input.follow_up_receipt.as_ref() {
            if receipt.idempotency_key.starts_with("transport-resume:") {
                let authorized: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM worker_transport_recovery
                     WHERE execution_id=? AND task_id=? AND work_unit_id=?
                       AND harness_session_id=? AND agent_id=?
                       AND profile_id=json_extract(?, '$.profile_id')
                       AND 'transport-resume:' || authorization_version || ':' || execution_id = ?
                       AND retry_at <= datetime('now'))",
                )
                .bind(&receipt.parent_execution_id)
                .bind(task_id)
                .bind(&admission.work_unit_id)
                .bind(&admission.execution.harness_session_id)
                .bind(&admission.execution.agent_id)
                .bind(&admission.execution.executor_config_snapshot_json)
                .bind(&receipt.idempotency_key)
                .fetch_one(&mut *tx)
                .await?;
                if !authorized {
                    return Err(DbError::VersionConflict);
                }
            }
            let duplicate_availability_child: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM execution parent
                 JOIN execution child ON child.parent_execution_id=parent.id
                 WHERE parent.id=? AND parent.status='failed'
                   AND json_extract(parent.executor_config_snapshot_json,
                       '$.routing.disposition.failure_class')='executor_unavailable')",
            )
            .bind(&receipt.parent_execution_id)
            .fetch_one(&mut *tx)
            .await?;
            if duplicate_availability_child {
                return Err(DbError::VersionConflict);
            }
        }
        let task_row = sqlx::query(
            "SELECT version, error_annotation, blocked_json, failed_json, metadata_json
             FROM task WHERE id = ? AND deleted_at IS NULL",
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?;
        let task_version: i64 = task_row.try_get("version")?;
        if task_version != input.expected_task_version {
            return Err(DbError::TaskVersionConflict {
                expected: input.expected_task_version,
                actual: task_version,
            });
        }
        let lifecycle_row = sqlx::query(
            "SELECT state, version, reason_kind, reason_ref
             FROM task_lifecycle WHERE task_id = ?",
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?;
        let current_state =
            parse_enum::<crate::TaskLifecycleState>(lifecycle_row.try_get("state")?)?;
        let current_lifecycle_version: i64 = lifecycle_row.try_get("version")?;
        let current_lifecycle_reason_kind: Option<String> = lifecycle_row.try_get("reason_kind")?;
        let current_lifecycle_reason_ref: Option<String> = lifecycle_row.try_get("reason_ref")?;
        if current_state != input.expected_lifecycle_state
            || current_lifecycle_version != input.expected_lifecycle_version
        {
            return Err(DbError::VersionConflict);
        }
        let retry_budget_exhausted: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM task_failure_retry_receipt receipt
                 WHERE receipt.task_id = ? AND receipt.disposition = 'exhausted'
                   AND NOT EXISTS (
                       SELECT 1 FROM task_retry_override override
                       WHERE override.exhaustion_receipt_id = receipt.id
                         AND override.task_id = receipt.task_id
                         AND override.failure_kind = receipt.failure_kind
                   )
             )",
        )
        .bind(task_id)
        .fetch_one(&mut *tx)
        .await?;
        if retry_budget_exhausted {
            return Err(DbError::Check(
                "Task retry budget is exhausted; WorkUnit Execution admission is fenced".to_owned(),
            ));
        }
        match (current_state, input.lifecycle_transitions.as_slice()) {
            (crate::TaskLifecycleState::Active, [])
            | (crate::TaskLifecycleState::Ready | crate::TaskLifecycleState::Blocked, [_])
            | (crate::TaskLifecycleState::Backlog, [_, _]) => {}
            _ => {
                return Err(DbError::Check(
                    "ordinary WorkUnit admission lifecycle path is outside the bounded activation contract"
                        .to_owned(),
                ));
            }
        }
        let mut planned_state = current_state;
        let mut planned_lifecycle_version = current_lifecycle_version;
        let mut planned_task_version = input.expected_task_version;
        for transition in &input.lifecycle_transitions {
            let expected_idempotency_key = match planned_state {
                crate::TaskLifecycleState::Backlog => {
                    format!("execution-start:{task_id}:backlog:{planned_lifecycle_version}")
                }
                crate::TaskLifecycleState::Ready | crate::TaskLifecycleState::Blocked => {
                    format!("execution-start:{task_id}:active:{planned_lifecycle_version}")
                }
                _ => String::new(),
            };
            let expected_reason_ref = match planned_state {
                crate::TaskLifecycleState::Backlog => format!("task:{task_id}:backlog-to-ready"),
                crate::TaskLifecycleState::Ready | crate::TaskLifecycleState::Blocked => {
                    format!("task:{task_id}:active")
                }
                _ => String::new(),
            };
            let expected_to_state = if planned_state == crate::TaskLifecycleState::Backlog {
                crate::TaskLifecycleState::Ready
            } else {
                crate::TaskLifecycleState::Active
            };
            let event_payload: serde_json::Value =
                serde_json::from_str(&transition.event.payload_json).map_err(|error| {
                    DbError::Check(format!("invalid lifecycle event payload: {error}"))
                })?;
            if transition.task_id != task_id
                || transition.expected_state != planned_state
                || transition.expected_lifecycle_version != planned_lifecycle_version
                || transition.expected_task_version != planned_task_version
                || transition.idempotency_key != expected_idempotency_key
                || transition.to_state != expected_to_state
                || transition.cause_kind != "system"
                || transition.cause_ref.as_deref() != Some("executor")
                || transition.reason_kind.as_deref() != Some("execution_start")
                || transition.reason_ref.as_deref() != Some(expected_reason_ref.as_str())
                || transition.gate_evaluation_id.is_some()
                || transition.event.event_type != "task.lifecycle_changed"
                || transition.event.entity_type != "task"
                || transition.event.entity_id != task_id
                || transition.event.scope_type != "task"
                || transition.event.scope_id != task_id
                || transition.event.correlation_id != transition.idempotency_key
                || transition.event.dedupe_key.as_deref()
                    != Some(
                        format!("task-lifecycle:{task_id}:{}", transition.idempotency_key).as_str(),
                    )
                || event_payload
                    .get("task_id")
                    .and_then(serde_json::Value::as_str)
                    != Some(task_id)
                || event_payload
                    .get("from_state")
                    .and_then(serde_json::Value::as_str)
                    != Some(planned_state.to_string().as_str())
                || event_payload
                    .get("to_state")
                    .and_then(serde_json::Value::as_str)
                    != Some(expected_to_state.to_string().as_str())
                || event_payload
                    .get("from_version")
                    .and_then(serde_json::Value::as_i64)
                    != Some(planned_lifecycle_version)
                || event_payload
                    .get("to_version")
                    .and_then(serde_json::Value::as_i64)
                    != planned_lifecycle_version.checked_add(1)
                || event_payload
                    .get("cause_kind")
                    .and_then(serde_json::Value::as_str)
                    != Some("system")
                || event_payload
                    .get("cause_ref")
                    .and_then(serde_json::Value::as_str)
                    != Some("executor")
                || event_payload
                    .get("reason_kind")
                    .and_then(serde_json::Value::as_str)
                    != Some("execution_start")
                || event_payload
                    .get("reason_ref")
                    .and_then(serde_json::Value::as_str)
                    != Some(expected_reason_ref.as_str())
            {
                return Err(DbError::Check(
                    "ordinary WorkUnit admission lifecycle receipt does not match its exact activation edge"
                        .to_owned(),
                ));
            }
            planned_state = transition.to_state;
            planned_lifecycle_version = planned_lifecycle_version
                .checked_add(1)
                .ok_or_else(|| DbError::Check("TaskLifecycle version overflow".to_owned()))?;
            planned_task_version = planned_task_version
                .checked_add(1)
                .ok_or_else(|| DbError::Check("Task version overflow".to_owned()))?;
        }
        if input.lifecycle_transitions.is_empty()
            && (current_state != crate::TaskLifecycleState::Active
                || current_lifecycle_version != input.expected_lifecycle_version)
        {
            return Err(DbError::VersionConflict);
        }

        if let Some(parent_execution_id) = admission.execution.parent_execution_id.as_deref() {
            let parent_is_exact: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM execution
                    WHERE id = ? AND task_id = ? AND work_unit_id = ?
                      AND workspace_id IS ?
                      AND status IN ('completed', 'failed', 'cancelled')
                )",
            )
            .bind(parent_execution_id)
            .bind(task_id)
            .bind(&admission.work_unit_id)
            .bind(admission.execution.workspace_id.as_deref())
            .fetch_one(&mut *tx)
            .await?;
            if !parent_is_exact {
                return Err(DbError::VersionConflict);
            }
        }

        match (current_state, input.clear_blocking_metadata.as_ref()) {
            (crate::TaskLifecycleState::Blocked, Some(clear)) => {
                if admission.execution.parent_execution_id.as_deref()
                    != Some(clear.blocking_execution_id.as_str())
                    || admission.work_unit_id != clear.blocking_work_unit_id
                    || current_lifecycle_reason_kind.as_deref()
                        != Some(clear.expected_lifecycle_reason_kind.as_str())
                    || task_row.try_get::<Option<String>, _>("error_annotation")?
                        != clear.expected_error_annotation
                    || task_row.try_get::<Option<String>, _>("blocked_json")?
                        != clear.expected_blocked_json
                    || task_row.try_get::<Option<String>, _>("metadata_json")?
                        != clear.expected_metadata_json
                    || task_row
                        .try_get::<Option<String>, _>("failed_json")?
                        .is_some()
                {
                    return Err(DbError::VersionConflict);
                }
                validate_blocking_metadata_execution_identity(
                    clear.expected_error_annotation.as_deref(),
                    clear.expected_blocked_json.as_deref(),
                    &clear.blocking_execution_id,
                )?;
                validate_current_execution_block_in_tx(
                    &mut tx,
                    task_id,
                    current_lifecycle_version,
                    current_lifecycle_reason_kind.as_deref(),
                    current_lifecycle_reason_ref.as_deref(),
                    &clear.blocking_execution_id,
                    &clear.blocking_work_unit_id,
                )
                .await?;
            }
            (crate::TaskLifecycleState::Blocked, None) => {
                return Err(DbError::Check(
                    "Blocked Task activation must resolve its exact current Execution block"
                        .to_owned(),
                ));
            }
            (_, Some(_)) => {
                return Err(DbError::Check(
                    "blocking metadata can only be cleared while resolving a Blocked Task"
                        .to_owned(),
                ));
            }
            (_, None) => {}
        }

        let mut lifecycle_events = Vec::with_capacity(input.lifecycle_transitions.len());
        for transition in &input.lifecycle_transitions {
            let (_, event) =
                super::gate_lifecycle::record_lifecycle_transition_in_tx(self, &mut tx, transition)
                    .await?;
            let updated_task = sqlx::query(
                "UPDATE task SET version = version + 1, updated_at = ?
                 WHERE id = ? AND version = ? AND deleted_at IS NULL",
            )
            .bind(&transition.updated_at)
            .bind(task_id)
            .bind(transition.expected_task_version)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated_task != 1 {
                return Err(DbError::VersionConflict);
            }
            lifecycle_events.push(event);
        }

        let mut final_task_version = planned_task_version;
        if let Some(clear) = input.clear_blocking_metadata {
            let updated_task = sqlx::query(
                "UPDATE task
                 SET error_annotation = NULL, blocked_json = NULL,
                     metadata_json = ?, version = version + 1, updated_at = ?
                 WHERE id = ? AND version = ? AND error_annotation IS ?
                   AND blocked_json IS ? AND failed_json IS NULL
                   AND metadata_json IS ? AND deleted_at IS NULL",
            )
            .bind(clear.replacement_metadata_json.as_deref())
            .bind(&admission.execution.created_at)
            .bind(task_id)
            .bind(final_task_version)
            .bind(clear.expected_error_annotation.as_deref())
            .bind(clear.expected_blocked_json.as_deref())
            .bind(clear.expected_metadata_json.as_deref())
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated_task != 1 {
                return Err(DbError::VersionConflict);
            }
            final_task_version = final_task_version
                .checked_add(1)
                .ok_or_else(|| DbError::Check("Task version overflow".to_owned()))?;
        }
        for lease in &admission.workspace_leases {
            if lease.task_version != final_task_version {
                return Err(DbError::Check(
                    "WorkUnit WorkspaceLease Task version does not match lifecycle admission"
                        .to_owned(),
                ));
            }
        }

        let review_work_unit_id = admission.work_unit_id.clone();
        let started_at = admission.execution.created_at.clone();
        let (execution, execution_event) = Box::pin(insert_work_unit_execution_in_tx(
            self,
            &mut tx,
            admission,
            artifact_input_ids,
            &execution_event_input,
        ))
        .await?;
        Box::pin(super::review_range::mark_range_review_started_in_tx(
            self,
            &mut tx,
            &review_work_unit_id,
            &started_at,
        ))
        .await?;
        if let Some(receipt) = input.follow_up_receipt {
            sqlx::query(
                "INSERT INTO execution_follow_up_receipt
                    (idempotency_key, parent_execution_id, request_digest, execution_id, created_at)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(&receipt.idempotency_key)
            .bind(&receipt.parent_execution_id)
            .bind(&receipt.request_digest)
            .bind(&execution.id)
            .bind(&execution.created_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(WorkUnitExecutionLifecycleWrite {
            execution,
            lifecycle_events,
            execution_event: Some(execution_event),
            idempotent_replay: false,
        })
    }

    async fn admit_recovery_for_work_unit_with_artifact_inputs(
        &self,
        input: RecoverWorkUnitExecution,
        artifact_input_ids: Vec<String>,
        execution_event_input: CreateDomainEvent,
    ) -> Result<RecoveryWorkUnitExecutionWrite> {
        let admission = input.admission;
        let transition = input.lifecycle_transition.as_ref();
        let parent_execution_id = admission
            .execution
            .parent_execution_id
            .as_deref()
            .ok_or_else(|| {
                DbError::Check("recovery Execution requires exact parent lineage".to_owned())
            })?;
        if admission.execution.status != ExecutionStatus::Running
            || execution_event_input.event_type != "execution.started"
            || execution_event_input.entity_type != "execution"
            || execution_event_input.entity_id != admission.execution.id
            || execution_event_input.scope_type != "task"
            || execution_event_input.scope_id != admission.execution.task_id
        {
            return Err(DbError::Check(
                "recovery admission requires one exact Running Execution and start event"
                    .to_owned(),
            ));
        }
        match (input.expected_lifecycle_state, transition) {
            (crate::TaskLifecycleState::Blocked, Some(transition))
                if transition.task_id == admission.execution.task_id
                    && transition.expected_state == crate::TaskLifecycleState::Blocked
                    && transition.to_state == crate::TaskLifecycleState::Active
                    && transition.cause_kind == "execution"
                    && transition.cause_ref.as_deref() == Some(parent_execution_id)
                    && transition.expected_task_version == input.expected_task_version
                    && transition.expected_lifecycle_version
                        == input.expected_lifecycle_version => {}
            (crate::TaskLifecycleState::Active, None) => {}
            _ => {
                return Err(DbError::Check(
                    "recovery lifecycle, parent, and Execution admission must identify one exact target"
                        .to_owned(),
                ));
            }
        }
        if input.ambiguous_block_selection.is_some()
            && (input.expected_lifecycle_state != crate::TaskLifecycleState::Blocked
                || transition.is_none()
                || input.request_receipt.is_none())
        {
            return Err(DbError::Check(
                "ambiguous recovery resolution requires a blocked lifecycle and human receipt"
                    .to_owned(),
            ));
        }
        if input.expected_lifecycle_state == crate::TaskLifecycleState::Active
            && (input.request_receipt.is_none() || transition.is_some())
        {
            return Err(DbError::Check(
                "manual recovery of an active Task requires an idempotent request receipt"
                    .to_owned(),
            ));
        }

        let request_receipt_key = if let Some(receipt) = input.request_receipt.as_ref() {
            if receipt.event_type != "execution.recovery_admitted"
                || receipt.entity_type != "execution"
                || receipt.entity_id != admission.execution.id
                || receipt.actor_type != "human"
                || receipt.actor_id.is_none()
                || receipt.scope_type != "task"
                || receipt.scope_id != admission.execution.task_id
                || receipt.causation_id.as_deref() != Some(parent_execution_id)
            {
                return Err(DbError::Check(
                    "recovery receipt must record the requesting Human and exact parent".to_owned(),
                ));
            }
            let payload: serde_json::Value = serde_json::from_str(&receipt.payload_json)
                .map_err(|error| DbError::Check(format!("invalid recovery receipt: {error}")))?;
            if payload.get("task_id").and_then(serde_json::Value::as_str)
                != Some(admission.execution.task_id.as_str())
                || payload
                    .get("parent_execution_id")
                    .and_then(serde_json::Value::as_str)
                    != Some(parent_execution_id)
                || payload
                    .get("work_unit_id")
                    .and_then(serde_json::Value::as_str)
                    != Some(admission.work_unit_id.as_str())
                || payload
                    .get("execution_id")
                    .and_then(serde_json::Value::as_str)
                    != Some(admission.execution.id.as_str())
                || payload
                    .get("request_digest")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|digest| {
                        digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                || receipt.dedupe_key.as_deref().is_none_or(str::is_empty)
                || payload
                    .get("requested_by")
                    .and_then(serde_json::Value::as_str)
                    != receipt.actor_id.as_deref()
                || payload
                    .get("expected_task_version")
                    .and_then(serde_json::Value::as_i64)
                    != Some(input.expected_task_version)
                || payload
                    .get("expected_lifecycle_version")
                    .and_then(serde_json::Value::as_i64)
                    != Some(input.expected_lifecycle_version)
                || payload
                    .get("expected_work_unit_version")
                    .and_then(serde_json::Value::as_i64)
                    != Some(admission.work_unit_version)
            {
                return Err(DbError::Check(
                    "recovery receipt must bind Task, parent, WorkUnit, child, and request digest"
                        .to_owned(),
                ));
            }
            receipt.dedupe_key.clone()
        } else {
            None
        };

        // Serialize the state read and every durable admission write. If a
        // WorkUnit, membership, Workspace, lease, or ArtifactInput check later
        // rejects the new Execution, this transaction also rolls back the
        // lifecycle transition and clearing of the old recovery annotation.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        if let (Some(receipt), Some(dedupe_key)) = (
            input.request_receipt.as_ref(),
            request_receipt_key.as_deref(),
        ) {
            if let Some(prior) = sqlx::query(
                "SELECT event_type, entity_type, entity_id, actor_type, actor_id,
                        scope_type, scope_id, payload_json
                 FROM domain_event WHERE dedupe_key = ?",
            )
            .bind(dedupe_key)
            .fetch_optional(&mut *tx)
            .await?
            {
                let prior_payload: serde_json::Value = serde_json::from_str(
                    &prior.try_get::<String, _>("payload_json")?,
                )
                .map_err(|error| {
                    DbError::Check(format!("stored recovery receipt is invalid: {error}"))
                })?;
                let requested_payload: serde_json::Value =
                    serde_json::from_str(&receipt.payload_json).map_err(|error| {
                        DbError::Check(format!("recovery receipt is invalid: {error}"))
                    })?;
                let prior_execution_id: String = prior.try_get("entity_id")?;
                if prior.try_get::<String, _>("event_type")? != "execution.recovery_admitted"
                    || prior.try_get::<String, _>("entity_type")? != "execution"
                    || prior.try_get::<String, _>("actor_type")? != receipt.actor_type
                    || prior.try_get::<Option<String>, _>("actor_id")? != receipt.actor_id
                    || prior.try_get::<String, _>("scope_type")? != "task"
                    || prior.try_get::<String, _>("scope_id")? != admission.execution.task_id
                    || prior_payload.get("request_digest")
                        != requested_payload.get("request_digest")
                    || prior_payload.get("task_id") != requested_payload.get("task_id")
                    || prior_payload.get("parent_execution_id")
                        != requested_payload.get("parent_execution_id")
                    || prior_payload.get("work_unit_id") != requested_payload.get("work_unit_id")
                    || prior_payload.get("requested_by") != requested_payload.get("requested_by")
                    || prior_payload
                        .get("execution_id")
                        .and_then(serde_json::Value::as_str)
                        != Some(prior_execution_id.as_str())
                {
                    return Err(DbError::IdempotencyConflict);
                }
                let execution = sqlx::query(
                    "SELECT * FROM execution
                     WHERE id = ? AND task_id = ? AND work_unit_id = ?
                       AND parent_execution_id = ?",
                )
                .bind(&prior_execution_id)
                .bind(&admission.execution.task_id)
                .bind(&admission.work_unit_id)
                .bind(parent_execution_id)
                .fetch_optional(&mut *tx)
                .await?
                .map(super::map_execution)
                .transpose()?
                .ok_or_else(|| {
                    DbError::Check(
                        "recovery receipt does not resolve to its exact child Execution".to_owned(),
                    )
                })?;
                let has_start_event: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM domain_event
                        WHERE event_type = 'execution.started'
                          AND entity_type = 'execution' AND entity_id = ?
                          AND scope_type = 'task' AND scope_id = ?
                    )",
                )
                .bind(&execution.id)
                .bind(&execution.task_id)
                .fetch_one(&mut *tx)
                .await?;
                if !has_start_event {
                    return Err(DbError::Check(
                        "recovery receipt child has no durable start event".to_owned(),
                    ));
                }
                tx.commit().await?;
                return Ok(RecoveryWorkUnitExecutionWrite {
                    execution,
                    lifecycle_event: None,
                    execution_event: None,
                    request_receipt_event: None,
                    idempotent_replay: true,
                });
            }
        }
        let task_row = sqlx::query(
            "SELECT version, error_annotation, blocked_json, failed_json, metadata_json
             FROM task WHERE id = ? AND deleted_at IS NULL",
        )
        .bind(&admission.execution.task_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?;
        let task_version: i64 = task_row.try_get("version")?;
        if task_version != input.expected_task_version {
            return Err(DbError::TaskVersionConflict {
                expected: input.expected_task_version,
                actual: task_version,
            });
        }
        if task_row.try_get::<Option<String>, _>("error_annotation")?
            != input.expected_error_annotation
            || task_row.try_get::<Option<String>, _>("blocked_json")? != input.expected_blocked_json
            || task_row.try_get::<Option<String>, _>("metadata_json")?
                != input.expected_metadata_json
            || task_row
                .try_get::<Option<String>, _>("failed_json")?
                .is_some()
        {
            return Err(DbError::VersionConflict);
        }
        let lifecycle_row = sqlx::query(
            "SELECT state, version, reason_kind, reason_ref
             FROM task_lifecycle WHERE task_id = ?",
        )
        .bind(&admission.execution.task_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?;
        let lifecycle_state =
            parse_enum::<crate::TaskLifecycleState>(lifecycle_row.try_get("state")?)?;
        let lifecycle_version: i64 = lifecycle_row.try_get("version")?;
        let lifecycle_reason_kind: Option<String> = lifecycle_row.try_get("reason_kind")?;
        let lifecycle_reason_ref: Option<String> = lifecycle_row.try_get("reason_ref")?;
        if lifecycle_state != input.expected_lifecycle_state
            || lifecycle_version != input.expected_lifecycle_version
        {
            return Err(DbError::VersionConflict);
        }
        if lifecycle_state == crate::TaskLifecycleState::Blocked {
            if let Some(selection) = input.ambiguous_block_selection.as_ref() {
                if lifecycle_reason_kind.as_deref() != Some("recovery_target_ambiguous")
                    || lifecycle_reason_ref.as_deref()
                        != Some(selection.expected_reason_ref.as_str())
                    || input.expected_blocked_json.is_some()
                {
                    return Err(DbError::VersionConflict);
                }
                let annotation = input
                    .expected_error_annotation
                    .as_deref()
                    .map(serde_json::from_str::<serde_json::Value>)
                    .transpose()
                    .map_err(|error| {
                        DbError::Check(format!("invalid ambiguous recovery annotation: {error}"))
                    })?;
                if annotation.as_ref().is_some_and(|annotation| {
                    annotation.get("type").and_then(serde_json::Value::as_str)
                        != Some("recovery_required")
                        || annotation
                            .get("blocking_reason")
                            .and_then(serde_json::Value::as_str)
                            != Some("recovery_target_ambiguous")
                        || !annotation
                            .get("blocked_execution_id")
                            .is_some_and(serde_json::Value::is_null)
                        || annotation
                            .get("recovery_actions")
                            .and_then(serde_json::Value::as_array)
                            .is_none_or(|actions| !actions.is_empty())
                }) {
                    return Err(DbError::VersionConflict);
                }
                let selected_manual_crash_execution: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM execution e
                        JOIN work_unit wu ON wu.id = e.work_unit_id
                        WHERE e.id = ? AND e.task_id = ? AND e.work_unit_id = ?
                          AND e.status = 'cancelled'
                          AND e.stop_reason IN ('crash_recovery', 'agent_timeout', 'graceful_shutdown')
                          AND e.resume_policy = 'manual'
                          AND e.work_unit_version = wu.version
                          AND e.workspace_id IS ?
                          AND e.actor_kind IS ? AND e.actor_id IS ?
                          AND e.role = wu.role
                          AND wu.task_id = ? AND wu.status = 'open'
                          AND NOT EXISTS (
                              SELECT 1 FROM execution child
                              WHERE child.parent_execution_id = e.id
                          )
                    )",
                )
                .bind(parent_execution_id)
                .bind(&admission.execution.task_id)
                .bind(&admission.work_unit_id)
                .bind(admission.execution.workspace_id.as_deref())
                .bind(
                    admission
                        .execution
                        .actor_ref
                        .as_ref()
                        .map(|actor| actor.kind().to_string()),
                )
                .bind(
                    admission
                        .execution
                        .actor_ref
                        .as_ref()
                        .map(|actor| actor.id()),
                )
                .bind(&admission.execution.task_id)
                .fetch_one(&mut *tx)
                .await?;
                if !selected_manual_crash_execution {
                    return Err(DbError::VersionConflict);
                }
            } else {
                if input.ambiguous_block_selection.is_some() {
                    return Err(DbError::VersionConflict);
                }
                validate_blocking_metadata_execution_identity(
                    input.expected_error_annotation.as_deref(),
                    input.expected_blocked_json.as_deref(),
                    parent_execution_id,
                )?;
                validate_current_execution_block_in_tx(
                    &mut tx,
                    &admission.execution.task_id,
                    lifecycle_version,
                    lifecycle_reason_kind.as_deref(),
                    lifecycle_reason_ref.as_deref(),
                    parent_execution_id,
                    &admission.work_unit_id,
                )
                .await?;
            }
        } else if task_row
            .try_get::<Option<String>, _>("error_annotation")?
            .is_some()
            || task_row
                .try_get::<Option<String>, _>("blocked_json")?
                .is_some()
            || task_row
                .try_get::<Option<String>, _>("failed_json")?
                .is_some()
        {
            return Err(DbError::VersionConflict);
        }
        let parent_is_exact: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM execution e
                JOIN work_unit wu ON wu.id = e.work_unit_id
                WHERE e.id = ? AND e.task_id = ? AND e.work_unit_id = ?
                  AND e.work_unit_version = wu.version
                  AND e.workspace_id IS ?
                  AND e.actor_kind IS ? AND e.actor_id IS ?
                  AND e.role = wu.role
                  AND e.status IN ('completed', 'failed', 'cancelled')
                  AND wu.task_id = ? AND wu.status = 'open'
            )",
        )
        .bind(parent_execution_id)
        .bind(&admission.execution.task_id)
        .bind(&admission.work_unit_id)
        .bind(admission.execution.workspace_id.as_deref())
        .bind(
            admission
                .execution
                .actor_ref
                .as_ref()
                .map(|actor| actor.kind().to_string()),
        )
        .bind(
            admission
                .execution
                .actor_ref
                .as_ref()
                .map(|actor| actor.id()),
        )
        .bind(&admission.execution.task_id)
        .fetch_one(&mut *tx)
        .await?;
        if !parent_is_exact {
            return Err(DbError::VersionConflict);
        }
        if let Some(receipt) = input.request_receipt.as_ref().filter(|_| {
            lifecycle_state == crate::TaskLifecycleState::Blocked
                && input.ambiguous_block_selection.is_none()
        }) {
            let (unit, agent, profile): (String, String, String) =
                sqlx::query_as(STALLED_WORKER_RECOVERY)
                    .bind(&admission.execution.task_id)
                    .bind(parent_execution_id)
                    .bind(receipt.actor_id.as_deref())
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or(DbError::VersionConflict)?;
            let snapshot: serde_json::Value = serde_json::from_str(
                admission
                    .execution
                    .executor_config_snapshot_json
                    .as_deref()
                    .unwrap_or_default(),
            )
            .map_err(|_| DbError::VersionConflict)?;
            let prior: Vec<String> = sqlx::query_scalar(
                "SELECT workspace_id FROM workspace_lease WHERE execution_id = ?",
            )
            .bind(parent_execution_id)
            .fetch_all(&mut *tx)
            .await?;
            if unit != admission.work_unit_id
                || admission.execution.agent_id.as_ref() != Some(&agent)
                || admission.execution.harness_session_id.is_some()
                || snapshot["profile_id"].as_str() != Some(profile.as_str())
                || prior.len() != admission.workspace_leases.len()
                || admission.workspace_leases.iter().any(|lease| {
                    lease
                        .workspace_id
                        .as_ref()
                        .is_none_or(|id| !prior.contains(id))
                })
            {
                return Err(DbError::VersionConflict);
            }
        } else if input.request_receipt.is_some() {
            let selected_human_recovery_execution: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM execution e
                    JOIN work_unit wu ON wu.id = e.work_unit_id
                    WHERE e.id = ? AND e.task_id = ? AND e.work_unit_id = ?
                      AND e.status = 'cancelled'
                      AND e.stop_reason IN ('crash_recovery', 'agent_timeout', 'graceful_shutdown')
                      AND (e.resume_policy = 'manual'
                           OR (? = 1 AND e.resume_policy = 'auto'))
                      AND e.work_unit_version = wu.version
                      AND e.workspace_id IS ?
                      AND e.actor_kind IS ? AND e.actor_id IS ?
                      AND e.role = wu.role
                      AND wu.task_id = ? AND wu.status = 'open'
                      AND NOT EXISTS (
                          SELECT 1 FROM execution child
                          WHERE child.parent_execution_id = e.id
                      )
                )",
            )
            .bind(parent_execution_id)
            .bind(&admission.execution.task_id)
            .bind(&admission.work_unit_id)
            .bind(i64::from(
                lifecycle_state == crate::TaskLifecycleState::Active,
            ))
            .bind(admission.execution.workspace_id.as_deref())
            .bind(
                admission
                    .execution
                    .actor_ref
                    .as_ref()
                    .map(|actor| actor.kind().to_string()),
            )
            .bind(
                admission
                    .execution
                    .actor_ref
                    .as_ref()
                    .map(|actor| actor.id()),
            )
            .bind(&admission.execution.task_id)
            .fetch_one(&mut *tx)
            .await?;
            if !selected_human_recovery_execution {
                return Err(DbError::VersionConflict);
            }
        }

        let requires_integration = sqlx::query_scalar::<_, i64>(
            "SELECT requires_integration FROM work_unit WHERE id = ? AND task_id = ?",
        )
        .bind(&admission.work_unit_id)
        .bind(&admission.execution.task_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?
            != 0;
        validate_work_unit_execution_leases_in_tx(&mut tx, &admission, requires_integration)
            .await?;
        let lease_task_version = if lifecycle_state == crate::TaskLifecycleState::Blocked {
            input
                .expected_task_version
                .checked_add(1)
                .ok_or_else(|| DbError::Check("Task version overflow".to_owned()))?
        } else {
            input.expected_task_version
        };
        for lease in &admission.workspace_leases {
            if lease.task_version != lease_task_version {
                return Err(DbError::Check(
                    "recovery WorkspaceLease does not match its exact Task and Execution"
                        .to_owned(),
                ));
            }
        }

        let lifecycle_event = if let Some(transition) = transition {
            let (_, event) =
                super::gate_lifecycle::record_lifecycle_transition_in_tx(self, &mut tx, transition)
                    .await?;
            let updated_task = sqlx::query(
                "UPDATE task
                 SET error_annotation = NULL, blocked_json = NULL,
                     version = version + 1, updated_at = ?
                 WHERE id = ? AND version = ? AND error_annotation IS ?
                   AND blocked_json IS ? AND failed_json IS NULL
                   AND metadata_json IS ? AND deleted_at IS NULL",
            )
            .bind(&transition.updated_at)
            .bind(&transition.task_id)
            .bind(transition.expected_task_version)
            .bind(input.expected_error_annotation.as_deref())
            .bind(input.expected_blocked_json.as_deref())
            .bind(input.expected_metadata_json.as_deref())
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated_task != 1 {
                return Err(DbError::VersionConflict);
            }
            Some(event)
        } else {
            None
        };

        let review_work_unit_id = admission.work_unit_id.clone();
        let started_at = admission.execution.created_at.clone();
        let (execution, execution_event) = Box::pin(insert_work_unit_execution_in_tx(
            self,
            &mut tx,
            admission,
            artifact_input_ids,
            &execution_event_input,
        ))
        .await?;
        Box::pin(super::review_range::mark_range_review_started_in_tx(
            self,
            &mut tx,
            &review_work_unit_id,
            &started_at,
        ))
        .await?;
        let request_receipt_event = if let Some(receipt) = input.request_receipt.as_ref() {
            Some(DomainEventRepo::append_event_in_tx(self, &mut tx, receipt).await?)
        } else {
            None
        };
        tx.commit().await?;
        Ok(RecoveryWorkUnitExecutionWrite {
            execution,
            lifecycle_event,
            execution_event: Some(execution_event),
            request_receipt_event,
            idempotent_replay: false,
        })
    }
}

#[async_trait]
impl WorkUnitWorkspaceRepo for SqliteDb {
    async fn get_scope_by_id(&self, id: &str) -> Result<Option<WorkspaceScope>> {
        let row = sqlx::query("SELECT * FROM workspace_scope WHERE workspace_id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| {
            Ok(WorkspaceScope {
                workspace_id: row.try_get("workspace_id")?,
                task_id: row.try_get("task_id")?,
                repo_id: row.try_get("repo_id")?,
                kind: parse_enum(row.try_get::<String, _>("scope_kind")?)?,
                work_unit_id: row.try_get("work_unit_id")?,
                workspace_group_id: row.try_get("workspace_group_id")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .transpose()
    }

    async fn list_by_work_unit_id(&self, work_unit_id: &str) -> Result<Vec<Workspace>> {
        sqlx::query(
            "SELECT w.* FROM workspace w
             JOIN workspace_scope s ON s.workspace_id = w.id AND s.task_id = w.task_id
             LEFT JOIN work_unit_repository_set_revision pin
               ON pin.work_unit_id = s.work_unit_id AND pin.task_id = s.task_id
             LEFT JOIN task_repository_set_revision_repo repository
               ON repository.task_id = pin.task_id
              AND repository.revision = pin.revision AND repository.repo_id = s.repo_id
             WHERE s.work_unit_id = ? AND s.scope_kind = 'work_unit'
             ORDER BY repository.position, s.repo_id, w.id",
        )
        .bind(work_unit_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(map_workspace)
        .collect()
    }

    async fn create_for_work_unit(&self, input: CreateWorkUnitWorkspace) -> Result<Workspace> {
        let ws = input.workspace;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let pinned_revision: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM work_unit_repository_set_revision
             WHERE work_unit_id = ? AND task_id = ?",
        )
        .bind(&input.work_unit_id)
        .bind(&ws.task_id)
        .fetch_optional(&mut *tx)
        .await?;
        if pinned_revision.is_none() {
            let current_revision =
                super::task_repository::ensure_initial_current_revision_in_tx(&mut tx, &ws.task_id)
                    .await?;
            super::task_repository::pin_work_unit_in_tx(
                &mut tx,
                &input.work_unit_id,
                &ws.task_id,
                current_revision.revision,
            )
            .await?;
        }
        sqlx::query(
            "INSERT INTO workspace (id, task_id, repo_id, worktree_path, branch, status,
                                    before_sha, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&ws.id)
        .bind(&ws.task_id)
        .bind(&ws.repo_id)
        .bind(&ws.worktree_path)
        .bind(&ws.branch)
        .bind(ws.status.to_string())
        .bind(ws.before_sha.as_deref())
        .bind(&ws.created_at)
        .bind(&ws.updated_at)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
        sqlx::query(
            "INSERT INTO workspace_scope (
                workspace_id, task_id, repo_id, scope_kind, work_unit_id,
                workspace_group_id, created_at
             ) VALUES (?, ?, ?, 'work_unit', ?, ?, ?)",
        )
        .bind(&ws.id)
        .bind(&ws.task_id)
        .bind(&ws.repo_id)
        .bind(&input.work_unit_id)
        .bind(&input.workspace_group_id)
        .bind(&ws.created_at)
        .execute(&mut *tx)
        .await
        .map_err(work_unit_write_error)?;
        let record = map_workspace(
            sqlx::query("SELECT * FROM workspace WHERE id = ?")
                .bind(&ws.id)
                .fetch_one(&mut *tx)
                .await?,
        )?;
        tx.commit().await?;
        Ok(record)
    }

    async fn list_by_task(&self, task_id: &str) -> Result<Vec<Workspace>> {
        sqlx::query("SELECT * FROM workspace WHERE task_id = ? ORDER BY created_at, id")
            .bind(task_id)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(map_workspace)
            .collect()
    }
}

async fn transition_work_unit_inner(
    db: &SqliteDb,
    input: TransitionWorkUnit,
    expected_authorization_version: Option<i64>,
    event_input: CreateDomainEvent,
) -> Result<CollaborationWrite<WorkUnit>> {
    if input.status == WorkUnitStatus::Open {
        return Err(DbError::InvalidTransition);
    }
    let mut tx = if expected_authorization_version.is_some() {
        db.pool.begin_with("BEGIN IMMEDIATE").await?
    } else {
        db.pool.begin().await?
    };
    if let Some(expected) = expected_authorization_version {
        let authorized: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM work_unit current_unit
                JOIN task_coordination coordination
                  ON coordination.task_id = current_unit.task_id
                WHERE current_unit.id = ?
                  AND coordination.authorization_version = ?
                  AND coordination.mode != 'manual'
                  AND coordination.revoked_at IS NULL
                  AND coordination.team_stale = 0
            )",
        )
        .bind(&input.id)
        .bind(expected)
        .fetch_one(&mut *tx)
        .await?;
        if !authorized {
            return Err(DbError::VersionConflict);
        }
    }
    let result = sqlx::query(
        "UPDATE work_unit SET status = ?, version = version + 1, updated_at = ?
         WHERE id = ? AND version = ? AND status = 'open'",
    )
    .bind(input.status.to_string())
    .bind(&input.updated_at)
    .bind(&input.id)
    .bind(input.expected_version)
    .execute(&mut *tx)
    .await
    .map_err(work_unit_write_error)?;
    if result.rows_affected() == 0 {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM work_unit WHERE id = ?)")
                .bind(&input.id)
                .fetch_one(&mut *tx)
                .await?;
        return if exists {
            Err(DbError::VersionConflict)
        } else {
            Err(DbError::NotFound)
        };
    }
    if let Some(reviewed_result) = input.reviewed_result.as_ref() {
        let task_id: String = sqlx::query_scalar("SELECT task_id FROM work_unit WHERE id = ?")
            .bind(&input.id)
            .fetch_one(&mut *tx)
            .await?;
        match (
            reviewed_result.result_artifact_id.as_deref(),
            reviewed_result.result_artifact_digest.as_deref(),
            reviewed_result.manifest_id.as_deref(),
            reviewed_result.manifest_json.as_deref(),
            reviewed_result.manifest_digest.as_deref(),
        ) {
            (
                Some(artifact_id),
                Some(artifact_digest),
                Some(manifest_id),
                Some(manifest_json),
                Some(manifest_digest),
            ) => {
                sqlx::query(
                    "INSERT INTO work_unit_artifact_manifest (
                        id, task_id, work_unit_id, work_unit_version, execution_id,
                        delivery_artifact_id, delivery_artifact_digest, manifest_json,
                        manifest_digest, created_at
                     ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(manifest_id)
                .bind(&task_id)
                .bind(&input.id)
                .bind(input.expected_version)
                .bind(&reviewed_result.execution_id)
                .bind(artifact_id)
                .bind(artifact_digest)
                .bind(manifest_json)
                .bind(manifest_digest)
                .bind(&input.updated_at)
                .execute(&mut *tx)
                .await?;
            }
            (None, None, None, None, None) => {}
            _ => {
                return Err(DbError::Check(
                    "completed reviewed result has incomplete Artifact manifest data".to_owned(),
                ));
            }
        }
        // The immutable V147 domain-event trigger freezes this exact result
        // into every pending subject when the completion event is appended
        // immediately below. The manifest must exist first so the V155
        // review-line projection captures its identity in the same commit.
    }
    let event = append_event(db, &mut tx, &event_input).await?;
    if let Some(reviewed_result) = input.reviewed_result.as_ref() {
        // V147 freezes the subject from the completion event. Project that
        // exact result directly as well, because SQLite does not run nested
        // V155 subject-update triggers from the V147 event trigger.
        sqlx::query(
            "INSERT OR IGNORE INTO work_unit_review_line (
                id, task_id, root_work_unit_id, current_work_unit_id,
                current_work_unit_version, current_result_execution_id,
                current_result_artifact_id, current_commit_sha, current_workspace_id,
                current_snapshot_digest, current_manifest_id, latest_report_artifact_id,
                latest_verdict, revision, created_at, updated_at
             )
             SELECT lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4'
                      || lower(substr(hex(randomblob(2)), 2, 3)) || '-'
                      || substr('89ab', 1 + (abs(random()) % 4), 1)
                      || lower(substr(hex(randomblob(2)), 2, 3)) || '-' || lower(hex(randomblob(6))),
                    subject.task_id, subject.reviewed_work_unit_id,
                    subject.reviewed_work_unit_id, subject.reviewed_work_unit_version,
                    subject.result_execution_id, subject.result_artifact_id,
                    subject.result_commit_sha, subject.result_workspace_id,
                    subject.workspace_snapshot_digest, ?, NULL, NULL, 1,
                    subject.created_at, ?
             FROM work_unit_review_subject subject
             WHERE subject.task_id = (SELECT task_id FROM work_unit WHERE id = ?)
               AND subject.reviewed_work_unit_id = ?
               AND subject.reviewed_work_unit_version = ?
               AND subject.result_execution_id = ?
               AND NOT EXISTS (
                   SELECT 1 FROM task_rework_receipt receipt
                   WHERE receipt.review_work_unit_id = subject.review_work_unit_id
               )",
        )
        .bind(reviewed_result.manifest_id.as_deref())
        .bind(&input.updated_at)
        .bind(&input.id)
        .bind(&input.id)
        .bind(input.expected_version)
        .bind(&reviewed_result.execution_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE work_unit_review_line
             SET current_work_unit_version = ?, current_result_execution_id = ?,
                 current_result_artifact_id = ?, current_commit_sha = ?,
                 current_workspace_id = ?, current_snapshot_digest = ?,
                 current_manifest_id = ?, latest_report_artifact_id = NULL,
                 latest_verdict = NULL, revision = revision + 1, updated_at = ?
             WHERE task_id = (SELECT task_id FROM work_unit WHERE id = ?)
               AND current_work_unit_id = ? AND current_result_execution_id IS NULL",
        )
        .bind(input.expected_version)
        .bind(&reviewed_result.execution_id)
        .bind(reviewed_result.result_artifact_id.as_deref())
        .bind(reviewed_result.result_commit_sha.as_deref())
        .bind(reviewed_result.result_workspace_id.as_deref())
        .bind(reviewed_result.workspace_snapshot_digest.as_deref())
        .bind(reviewed_result.manifest_id.as_deref())
        .bind(&input.updated_at)
        .bind(&input.id)
        .bind(&input.id)
        .execute(&mut *tx)
        .await?;
        let review_line_projected: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM work_unit_review_line
                WHERE task_id = (SELECT task_id FROM work_unit WHERE id = ?)
                  AND current_work_unit_id = ?
                  AND current_result_execution_id = ?
                  AND current_manifest_id IS ?
            )",
        )
        .bind(&input.id)
        .bind(&input.id)
        .bind(&reviewed_result.execution_id)
        .bind(reviewed_result.manifest_id.as_deref())
        .fetch_one(&mut *tx)
        .await?;
        if !review_line_projected {
            return Err(DbError::Check(
                "completed WorkUnit result was not frozen into its review line".to_owned(),
            ));
        }
    }
    let record = map_work_unit(
        sqlx::query("SELECT * FROM work_unit WHERE id = ?")
            .bind(&input.id)
            .fetch_one(&mut *tx)
            .await?,
    )?;
    tx.commit().await?;
    Ok(CollaborationWrite { record, event })
}

const DEPENDENCY_SELECT: &str = "SELECT d.*, CASE WHEN p.status = 'completed'
                   AND (p.requires_integration = 0 OR EXISTS (
                       SELECT 1 FROM work_unit_integration i
                       WHERE i.work_unit_id = p.id AND i.task_id = p.task_id
                         AND i.outcome = 'success'
                   )) THEN 1 ELSE 0 END AS satisfied
             FROM work_unit_dependency d
             JOIN work_unit p ON p.id = d.depends_on_work_unit_id AND p.task_id = d.task_id";
const SCOPE_FROM: &str = "FROM work_unit_repository scope
             JOIN work_unit_repository_set_revision pin
               ON pin.work_unit_id = scope.work_unit_id AND pin.task_id = scope.task_id
             JOIN task_repository_set_revision_repo repository
               ON repository.task_id = pin.task_id AND repository.revision = pin.revision
              AND repository.repo_id = scope.repo_id";

impl SqliteDb {
    pub async fn task_work_unit_facts(
        &self,
        task_id: &str,
    ) -> Result<std::collections::HashMap<String, crate::WorkUnitFacts>> {
        let mut facts = std::collections::HashMap::<String, crate::WorkUnitFacts>::new();
        let mut tx = self.pool.begin().await?;
        for row in sqlx::query(&format!(
            "{DEPENDENCY_SELECT} WHERE d.task_id=? ORDER BY d.depends_on_work_unit_id"
        ))
        .bind(task_id)
        .fetch_all(&mut *tx)
        .await?
        {
            let dependency = map_dependency(row)?;
            facts
                .entry(dependency.work_unit_id.clone())
                .or_default()
                .dependencies
                .push(dependency);
        }
        for (unit, id) in sqlx::query_as::<_, (String, String)>(
            "SELECT work_unit_id,id FROM execution WHERE task_id=? AND work_unit_id IS NOT NULL
             AND status='running' ORDER BY created_at,id",
        )
        .bind(task_id)
        .fetch_all(&mut *tx)
        .await?
        {
            facts.entry(unit).or_default().running_ids.push(id);
        }
        for unit in sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT work_unit_id FROM work_unit_integration WHERE task_id=? AND outcome='success'",
        ).bind(task_id).fetch_all(&mut *tx).await? {
            facts.entry(unit).or_default().integrated = true;
        }
        tx.commit().await?;
        Ok(facts)
    }

    pub async fn task_work_unit_repositories(
        &self,
        task_id: &str,
    ) -> Result<Vec<(String, String)>> {
        Ok(sqlx::query_as(&format!("SELECT scope.work_unit_id,scope.repo_id {SCOPE_FROM} WHERE scope.task_id = ? ORDER BY repository.position,scope.repo_id"))
            .bind(task_id).fetch_all(&self.pool).await?)
    }
}
