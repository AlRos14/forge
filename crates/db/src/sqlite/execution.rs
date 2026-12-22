use super::*;
use crate::{
    now_rfc3339, ActorKind, AgentExecutionStats, ExecutionStatus, ExecutionTaskRoleAuthority,
    ExecutionTaskRoleAuthorityRepo, LocalProviderStartFailure, PendingProviderStartFailure,
    RunningExecutionFailure,
};
use std::collections::HashSet;

fn map_execution_repository_result(row: SqliteRow) -> Result<crate::ExecutionRepositoryResult> {
    Ok(crate::ExecutionRepositoryResult {
        execution_id: row.try_get("execution_id")?,
        task_id: row.try_get("task_id")?,
        repo_id: row.try_get("repo_id")?,
        workspace_id: row.try_get("workspace_id")?,
        before_sha: row.try_get("before_sha")?,
        after_sha: row.try_get("after_sha")?,
        snapshot_digest: row.try_get("snapshot_digest")?,
        created_at: row.try_get("created_at")?,
    })
}

fn same_execution_repository_result(
    left: &crate::ExecutionRepositoryResult,
    right: &crate::ExecutionRepositoryResult,
) -> bool {
    left.execution_id == right.execution_id
        && left.task_id == right.task_id
        && left.repo_id == right.repo_id
        && left.workspace_id == right.workspace_id
        && left.before_sha == right.before_sha
        && left.after_sha == right.after_sha
        && left.snapshot_digest == right.snapshot_digest
}

fn map_review_execution_subject(row: SqliteRow) -> Result<ReviewExecutionSubject> {
    Ok(ReviewExecutionSubject {
        execution_id: row.try_get("execution_id")?,
        task_id: row.try_get("task_id")?,
        workspace_id: row.try_get("workspace_id")?,
        base_commit_sha: row.try_get("base_commit_sha")?,
        head_commit_sha: row.try_get("head_commit_sha")?,
        workspace_snapshot_digest: row.try_get("workspace_snapshot_digest")?,
        created_at: row.try_get("created_at")?,
    })
}

fn map_execution_task_role_authority(row: &SqliteRow) -> Result<ExecutionTaskRoleAuthority> {
    Ok(ExecutionTaskRoleAuthority {
        execution_id: row.try_get("execution_id")?,
        task_role_id: row.try_get("task_role_id")?,
        task_role_version: row.try_get("task_role_version")?,
        configuration_json: row.try_get("configuration_json")?,
        capabilities_json: row.try_get("capabilities_json")?,
        membership_id: row.try_get("membership_id")?,
        actor_kind: ActorKind::from_str(&row.try_get::<String, _>("actor_kind")?)
            .map_err(|_| DbError::InvalidTransition)?,
        actor_id: row.try_get("actor_id")?,
        source: row.try_get("source")?,
        captured_at: row.try_get("captured_at")?,
    })
}

#[async_trait]
impl ExecutionTaskRoleAuthorityRepo for SqliteDb {
    async fn get_by_execution_id(
        &self,
        execution_id: &str,
    ) -> Result<Option<ExecutionTaskRoleAuthority>> {
        let row = sqlx::query("SELECT * FROM execution_task_role_authority WHERE execution_id = ?")
            .bind(execution_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(map_execution_task_role_authority)
            .transpose()
    }
}

async fn insert_review_execution_subject_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    subject: &CreateReviewExecutionSubject,
) -> Result<ReviewExecutionSubject> {
    sqlx::query(
        "INSERT INTO review_execution_subject (
            execution_id, task_id, workspace_id, base_commit_sha, head_commit_sha,
            workspace_snapshot_digest, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&subject.execution_id)
    .bind(&subject.task_id)
    .bind(&subject.workspace_id)
    .bind(&subject.base_commit_sha)
    .bind(&subject.head_commit_sha)
    .bind(&subject.workspace_snapshot_digest)
    .bind(&subject.created_at)
    .execute(&mut **tx)
    .await?;
    let row = sqlx::query("SELECT * FROM review_execution_subject WHERE execution_id = ?")
        .bind(&subject.execution_id)
        .fetch_one(&mut **tx)
        .await?;
    map_review_execution_subject(row)
}

fn review_subject_identity_matches(
    current: &ReviewExecutionSubject,
    proposed: &CreateReviewExecutionSubject,
) -> bool {
    current.execution_id == proposed.execution_id
        && current.task_id == proposed.task_id
        && current.workspace_id == proposed.workspace_id
        && current.base_commit_sha == proposed.base_commit_sha
        && current.head_commit_sha == proposed.head_commit_sha
        && current.workspace_snapshot_digest == proposed.workspace_snapshot_digest
}

fn provider_start_event_matches_execution(
    event: &CreateDomainEvent,
    execution: &Execution,
    event_type: &str,
) -> bool {
    let actor = execution.actor_ref();
    let expected_dedupe_key = format!("{event_type}:{}", execution.id);
    event.event_type == event_type
        && event.entity_type == "execution"
        && event.entity_id == execution.id
        && event.actor_type
            == actor
                .as_ref()
                .map(|actor| actor.kind().to_string())
                .unwrap_or_default()
        && event.actor_id.as_deref() == actor.as_ref().map(|actor| actor.id())
        && event.scope_type == "task"
        && event.scope_id == execution.task_id
        && event.correlation_id == execution.id
        && event.causation_id == execution.parent_execution_id
        && event.causation_depth == i64::from(execution.parent_execution_id.is_some())
        && event.dedupe_key.as_deref() == Some(expected_dedupe_key.as_str())
}

fn provider_start_event_semantics_match(
    row: &SqliteRow,
    input: &CreateDomainEvent,
) -> Result<bool> {
    Ok(row.try_get::<String, _>("event_type")? == input.event_type
        && row.try_get::<String, _>("entity_type")? == input.entity_type
        && row.try_get::<String, _>("entity_id")? == input.entity_id
        && row.try_get::<String, _>("actor_type")? == input.actor_type
        && row.try_get::<Option<String>, _>("actor_id")? == input.actor_id
        && row.try_get::<String, _>("scope_type")? == input.scope_type
        && row.try_get::<String, _>("scope_id")? == input.scope_id
        && row.try_get::<String, _>("correlation_id")? == input.correlation_id
        && row.try_get::<Option<String>, _>("causation_id")? == input.causation_id
        && row.try_get::<i64, _>("causation_depth")? == input.causation_depth
        && row.try_get::<Option<String>, _>("dedupe_key")? == input.dedupe_key
        && row.try_get::<String, _>("payload_json")? == input.payload_json)
}

async fn create_human_review_execution(
    db: &SqliteDb,
    input: CreateExecution,
    subject: Option<CreateReviewExecutionSubject>,
    event: CreateDomainEvent,
) -> Result<(Execution, Option<ReviewExecutionSubject>, DomainEvent)> {
    let human_actor_id = match input.actor_ref.as_ref() {
        Some(ActorRef::Human(user_id)) => Some(user_id.as_str()),
        _ => None,
    };
    let subject_matches = match subject.as_ref() {
        Some(subject) => {
            input.workspace_id.as_deref() == Some(subject.workspace_id.as_str())
                && input.before_sha.as_deref() == Some(subject.base_commit_sha.as_str())
                && input.after_sha.as_deref() == Some(subject.head_commit_sha.as_str())
                && input.id == subject.execution_id
                && input.task_id == subject.task_id
        }
        None => {
            input.workspace_id.is_none() && input.before_sha.is_none() && input.after_sha.is_none()
        }
    };
    if input.status != ExecutionStatus::Running
        || human_actor_id.is_none()
        || !subject_matches
        || event.event_type != "execution.started"
        || event.entity_type != "execution"
        || event.entity_id != input.id
        || event.scope_type != "task"
        || event.scope_id != input.task_id
        || event.actor_type != "human"
        || event.actor_id.as_deref() != human_actor_id
    {
        return Err(DbError::Check(
            "Human Review Execution, optional exact subject, and start event must share one identity"
                .to_owned(),
        ));
    }

    let mut tx = db.pool.begin().await?;
    if !human_has_current_role_capability_in_tx(
        &mut tx,
        &input.task_id,
        &input.role,
        "formal_review",
        human_actor_id.expect("shape validation requires a Human Actor"),
    )
    .await?
    {
        return Err(DbError::Check(
            "new Human Review Execution requires current authoritative reviewer membership"
                .to_owned(),
        ));
    }
    let execution = SqliteDb::create_execution_in_tx(&mut tx, &input, None).await?;
    let subject = match subject.as_ref() {
        Some(subject) => Some(insert_review_execution_subject_in_tx(&mut tx, subject).await?),
        None => None,
    };
    let event = DomainEventRepo::append_event_in_tx(db, &mut tx, &event).await?;
    tx.commit().await?;
    Ok((execution, subject, event))
}

/// Recheck current Human role authority inside the same SQLite transaction as
/// an authoritative Review write. Only a current target TaskRole membership
/// can authorize it.
pub(super) async fn human_has_current_role_capability_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: &str,
    role: &str,
    capability: &str,
    user_id: &str,
) -> Result<bool> {
    let Some(canonical_role) = crate::canonical_task_role_name(role) else {
        return Ok(false);
    };
    let authorized: i64 = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1
            FROM task_role AS role
            JOIN task_role_capability_configuration AS configuration
              ON configuration.task_role_id = role.id
            JOIN role_membership AS membership
              ON membership.task_role_id = role.id
            WHERE role.task_id = ? AND role.role = ?
              AND json_valid(configuration.configuration_json)
              AND json_extract(configuration.configuration_json, '$.schema_version') = 1
              AND EXISTS (
                  SELECT 1 FROM json_each(configuration.configuration_json, '$.capabilities')
                  WHERE type = 'text' AND value = ?
              )
              AND membership.actor_kind = 'human'
              AND membership.actor_id = ?
              AND membership.status = 'active'
         )",
    )
    .bind(task_id)
    .bind(&canonical_role)
    .bind(capability)
    .bind(user_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(authorized != 0)
}

pub(super) async fn execution_snapshot_has_capability_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    execution_id: &str,
    capability: &str,
) -> Result<bool> {
    let authorized: i64 = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM execution_task_role_authority authority
            JOIN json_each(authority.capabilities_json) capability
            WHERE authority.execution_id = ?
              AND capability.type = 'text' AND capability.value = ?
         )",
    )
    .bind(execution_id)
    .bind(capability)
    .fetch_one(&mut **tx)
    .await?;
    Ok(authorized != 0)
}

#[async_trait]
impl ExecutionRepo for SqliteDb {
    async fn create(&self, input: CreateExecution) -> Result<Execution> {
        let mut transaction = self.pool.begin().await?;
        let execution = Self::create_execution_in_tx(&mut transaction, &input, None).await?;
        transaction.commit().await?;
        Ok(execution)
    }

    async fn record_repository_results(
        &self,
        execution_id: &str,
        rows: &[crate::ExecutionRepositoryResult],
    ) -> Result<Vec<crate::ExecutionRepositoryResult>> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let execution_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM execution WHERE id = ?)")
                .bind(execution_id)
                .fetch_one(&mut *tx)
                .await?;
        if !execution_exists {
            return Err(DbError::NotFound);
        }

        let mut repo_ids = HashSet::with_capacity(rows.len());
        for row in rows {
            if row.execution_id != execution_id || !repo_ids.insert(row.repo_id.as_str()) {
                return Err(DbError::Check(
                    "Execution repository results must use the exact Execution and unique repositories"
                        .to_owned(),
                ));
            }
        }

        let existing_rows = sqlx::query(
            "SELECT execution_id, task_id, repo_id, workspace_id, before_sha,
                    after_sha, snapshot_digest, created_at
             FROM execution_repository_result WHERE execution_id = ?",
        )
        .bind(execution_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(map_execution_repository_result)
        .collect::<Result<Vec<_>>>()?;
        if existing_rows.iter().any(|existing| {
            !rows
                .iter()
                .any(|row| same_execution_repository_result(row, existing))
        }) {
            return Err(DbError::VersionConflict);
        }

        for row in rows {
            if existing_rows
                .iter()
                .any(|existing| same_execution_repository_result(row, existing))
            {
                continue;
            }
            sqlx::query(
                "INSERT INTO execution_repository_result (
                    execution_id, task_id, repo_id, workspace_id, before_sha,
                    after_sha, snapshot_digest, created_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&row.execution_id)
            .bind(&row.task_id)
            .bind(&row.repo_id)
            .bind(&row.workspace_id)
            .bind(row.before_sha.as_deref())
            .bind(row.after_sha.as_deref())
            .bind(row.snapshot_digest.as_deref())
            .bind(&row.created_at)
            .execute(&mut *tx)
            .await?;
        }

        let stored = sqlx::query(
            "SELECT execution_id, task_id, repo_id, workspace_id, before_sha,
                    after_sha, snapshot_digest, created_at
             FROM execution_repository_result WHERE execution_id = ?
             ORDER BY repo_id",
        )
        .bind(execution_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(map_execution_repository_result)
        .collect::<Result<Vec<_>>>()?;
        if stored.len() != rows.len()
            || stored.iter().any(|stored_row| {
                !rows
                    .iter()
                    .any(|row| same_execution_repository_result(row, stored_row))
            })
        {
            return Err(DbError::VersionConflict);
        }
        tx.commit().await?;
        Ok(stored)
    }

    async fn list_repository_results(
        &self,
        execution_id: &str,
    ) -> Result<Vec<crate::ExecutionRepositoryResult>> {
        sqlx::query(
            "SELECT result.execution_id, result.task_id, result.repo_id,
                    result.workspace_id, result.before_sha, result.after_sha,
                    result.snapshot_digest, result.created_at
             FROM execution_repository_result result
             LEFT JOIN execution execution_row
               ON execution_row.id = result.execution_id
              AND execution_row.task_id = result.task_id
             LEFT JOIN work_unit_repository_set_revision pin
               ON pin.work_unit_id = execution_row.work_unit_id
              AND pin.task_id = result.task_id
             LEFT JOIN task_repository_set_revision_repo repository
               ON repository.task_id = pin.task_id
              AND repository.revision = pin.revision
              AND repository.repo_id = result.repo_id
             WHERE result.execution_id = ?
             ORDER BY repository.position, result.repo_id",
        )
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(map_execution_repository_result)
        .collect()
    }

    async fn create_with_event(
        &self,
        input: CreateExecution,
        event: CreateDomainEvent,
    ) -> Result<(Execution, DomainEvent)> {
        let mut transaction = self.pool.begin().await?;
        let execution = Self::create_execution_in_tx(&mut transaction, &input, None).await?;
        let event = DomainEventRepo::append_event_in_tx(self, &mut transaction, &event).await?;
        transaction.commit().await?;
        Ok((execution, event))
    }

    async fn create_human_review_execution_with_subject(
        &self,
        input: CreateExecution,
        subject: CreateReviewExecutionSubject,
        event: CreateDomainEvent,
    ) -> Result<ReviewExecutionSubjectWrite> {
        let (execution, subject, event) =
            create_human_review_execution(self, input, Some(subject), event).await?;
        Ok(ReviewExecutionSubjectWrite {
            execution,
            subject: subject.expect("workspace-bound method supplies a subject"),
            event: Some(event),
        })
    }

    async fn create_human_review_execution_without_subject(
        &self,
        input: CreateExecution,
        event: CreateDomainEvent,
    ) -> Result<(Execution, DomainEvent)> {
        let (execution, subject, event) =
            create_human_review_execution(self, input, None, event).await?;
        debug_assert!(subject.is_none());
        Ok((execution, event))
    }

    async fn freeze_review_execution_subject(
        &self,
        subject: CreateReviewExecutionSubject,
        updated_at: &str,
        event: CreateDomainEvent,
    ) -> Result<ReviewExecutionSubjectWrite> {
        if event.event_type != "execution.review_subject_frozen"
            || event.entity_type != "execution"
            || event.entity_id != subject.execution_id
            || event.scope_type != "task"
            || event.scope_id != subject.task_id
        {
            return Err(DbError::Check(
                "Review subject event must identify its exact Execution and Task".to_owned(),
            ));
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(&subject.execution_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(map_execution)
            .transpose()?
            .ok_or(DbError::NotFound)?;
        if execution.task_id != subject.task_id
            || !execution_snapshot_has_capability_in_tx(&mut tx, &execution.id, "formal_review")
                .await?
            || execution.status != ExecutionStatus::Running
            || execution.workspace_id.as_deref() != Some(subject.workspace_id.as_str())
        {
            return Err(DbError::Check(
                "Review subject requires its exact Running reviewer Execution".to_owned(),
            ));
        }
        let actor = execution.actor_ref().ok_or_else(|| {
            DbError::Check("Review subject requires a persisted Human or Agent ActorRef".to_owned())
        })?;
        if event.actor_type != actor.kind().to_string()
            || event.actor_id.as_deref() != Some(actor.id())
        {
            return Err(DbError::Check(
                "Review subject event ActorRef must match its exact Execution".to_owned(),
            ));
        }

        let existing = sqlx::query("SELECT * FROM review_execution_subject WHERE execution_id = ?")
            .bind(&subject.execution_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(map_review_execution_subject)
            .transpose()?;
        if let Some(existing) = existing {
            if !review_subject_identity_matches(&existing, &subject)
                || execution.before_sha.as_deref() != Some(existing.base_commit_sha.as_str())
                || execution.after_sha.as_deref() != Some(existing.head_commit_sha.as_str())
            {
                return Err(DbError::Check(
                    "Review Execution subject is already frozen to a different identity".to_owned(),
                ));
            }
            tx.commit().await?;
            return Ok(ReviewExecutionSubjectWrite {
                execution,
                subject: existing,
                event: None,
            });
        }

        if execution
            .before_sha
            .as_deref()
            .is_some_and(|value| value != subject.base_commit_sha)
            || execution
                .after_sha
                .as_deref()
                .is_some_and(|value| value != subject.head_commit_sha)
        {
            return Err(DbError::Check(
                "Review Execution commit identity conflicts with its frozen subject".to_owned(),
            ));
        }
        let updated = sqlx::query(
            "UPDATE execution SET before_sha = ?, after_sha = ?, updated_at = ?
             WHERE id = ? AND task_id = ? AND status = 'running'",
        )
        .bind(&subject.base_commit_sha)
        .bind(&subject.head_commit_sha)
        .bind(updated_at)
        .bind(&subject.execution_id)
        .bind(&subject.task_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated != 1 {
            return Err(DbError::VersionConflict);
        }
        let row = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(&subject.execution_id)
            .fetch_one(&mut *tx)
            .await?;
        let execution = map_execution(row)?;
        let subject = insert_review_execution_subject_in_tx(&mut tx, &subject).await?;
        let event = DomainEventRepo::append_event_in_tx(self, &mut tx, &event).await?;
        tx.commit().await?;
        Ok(ReviewExecutionSubjectWrite {
            execution,
            subject,
            event: Some(event),
        })
    }

    async fn get_review_execution_subject(
        &self,
        execution_id: &str,
    ) -> Result<Option<ReviewExecutionSubject>> {
        sqlx::query("SELECT * FROM review_execution_subject WHERE execution_id = ?")
            .bind(execution_id)
            .fetch_optional(self.pool())
            .await?
            .map(map_review_execution_subject)
            .transpose()
    }

    async fn find_running_human_review_execution(
        &self,
        task_id: &str,
        task_role_id: &str,
        user_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<Option<Execution>> {
        sqlx::query(
            "SELECT execution.* FROM execution
             JOIN execution_task_role_authority authority
               ON authority.execution_id = execution.id
             JOIN json_each(authority.capabilities_json) capability
             WHERE execution.task_id = ? AND authority.task_role_id = ?
               AND capability.type = 'text' AND capability.value = 'formal_review'
               AND execution.actor_kind = 'human' AND execution.actor_id = ?
               AND execution.status = 'running' AND execution.workspace_id IS ?
             ORDER BY execution.created_at DESC, execution.id DESC LIMIT 1",
        )
        .bind(task_id)
        .bind(task_role_id)
        .bind(user_id)
        .bind(workspace_id)
        .fetch_optional(self.pool())
        .await?
        .map(map_execution)
        .transpose()
    }

    async fn create_with_artifact_inputs_and_event(
        &self,
        input: CreateExecution,
        artifact_input_ids: Vec<String>,
        event: CreateDomainEvent,
    ) -> Result<(Execution, DomainEvent)> {
        if input.status != ExecutionStatus::Running
            || event.event_type != "execution.started"
            || event.entity_type != "execution"
            || event.entity_id != input.id
            || event.scope_type != "task"
            || event.scope_id != input.task_id
        {
            return Err(DbError::Check(
                "Artifact inputs require the matching Running Execution start event".to_owned(),
            ));
        }

        let mut transaction = self.pool.begin().await?;
        let execution = Self::create_execution_in_tx(&mut transaction, &input, None).await?;
        for artifact_id in artifact_input_ids {
            super::collaboration::pin_execution_artifact_input_in_tx(
                &mut transaction,
                &input.id,
                &artifact_id,
                &input.created_at,
            )
            .await?;
        }
        let event = DomainEventRepo::append_event_in_tx(self, &mut transaction, &event).await?;
        transaction.commit().await?;
        Ok((execution, event))
    }

    async fn create_orchestrator_execution(
        &self,
        input: CreateExecution,
        wake_id: &str,
        attempt_number: i64,
        lease_owner: &str,
        event: CreateDomainEvent,
    ) -> Result<(Execution, DomainEvent)> {
        let Some(ActorRef::Agent(agent_id)) = input.actor_ref.as_ref() else {
            return Err(DbError::Check(
                "automatic orchestrator Execution requires an Agent ActorRef".to_owned(),
            ));
        };
        if input.workspace_id.is_some()
            || event.event_type != "execution.started"
            || event.entity_type != "execution"
            || event.entity_id != input.id
            || event.scope_type != "task"
            || event.scope_id != input.task_id
            || event.actor_type != "agent"
            || event.actor_id.as_deref() != Some(agent_id.as_str())
        {
            return Err(DbError::Check(
                "orchestrator Execution must be workspace-free with its exact role".to_owned(),
            ));
        }
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let admitted: i64 = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM orchestrator_wake w
                JOIN orchestrator_wake_execution x ON x.wake_id = w.id
                JOIN task current_task ON current_task.id = w.task_id
                JOIN project current_project ON current_project.id = current_task.project_id
                JOIN agent_current current_agent ON current_agent.id = w.actor_id
                WHERE w.id = ? AND w.task_id = ? AND w.actor_kind = 'agent'
                  AND w.actor_id = ?
                  AND EXISTS (
                      SELECT 1 FROM task_role role
                      JOIN task_role_capability_configuration configuration
                        ON configuration.task_role_id = role.id
                      WHERE role.id = w.task_role_id AND role.task_id = w.task_id
                        AND role.role = ? AND role.version = w.task_role_version
                        AND role.policy_json = w.task_role_policy_json
                        AND EXISTS (
                            SELECT 1 FROM json_each(configuration.configuration_json, '$.capabilities')
                            WHERE type = 'text' AND value = 'orchestration'
                        )
                  )
                  AND current_project.owner_id IS NOT NULL
                  AND current_project.owner_id = current_agent.owner_id
                  AND EXISTS (
                      SELECT 1 FROM project_member pm
                      WHERE pm.project_id = current_project.id
                        AND pm.user_id = current_agent.owner_id
                        AND pm.role IN ('owner', 'admin', 'member')
                  )
                  AND w.state = 'leased' AND w.lease_owner = ?
                  AND EXISTS (
                      SELECT 1 FROM role_membership rm
                      WHERE rm.task_role_id = w.task_role_id
                        AND rm.actor_kind = 'agent' AND rm.actor_id = w.actor_id
                        AND rm.status = 'active'
                  )
                  AND x.attempt_number = ? AND x.execution_id = ?
                  AND x.state = 'reserved'
            )",
        )
        .bind(wake_id)
        .bind(&input.task_id)
        .bind(agent_id)
        .bind(&input.role)
        .bind(lease_owner)
        .bind(attempt_number)
        .bind(&input.id)
        .fetch_one(&mut *transaction)
        .await?;
        if admitted == 0 {
            return Err(DbError::VersionConflict);
        }
        // A pause may commit after the lease. Fence both the turn receipt
        // and Execution under the same writer lock as dispatch transitions.
        let paused: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_dispatch WHERE task_id=? AND state='paused')",
        )
        .bind(&input.task_id)
        .fetch_one(&mut *transaction)
        .await?;
        if paused {
            return Err(DbError::TaskDispatchPaused);
        }
        let charge_turn: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_coordination c JOIN orchestrator_wake w ON w.task_id=c.task_id
                WHERE w.id=? AND NOT EXISTS(SELECT 1 FROM task_coordination_request request WHERE request.wake_id=w.id) AND c.mode!='manual'
                  AND c.coordinator_task_role_id=w.task_role_id AND c.coordinator_actor_kind=w.actor_kind
                  AND c.coordinator_actor_id=w.actor_id)"
        ).bind(wake_id).fetch_one(&mut *transaction).await?;
        if charge_turn {
            let receipt = sqlx::query("INSERT OR IGNORE INTO task_orchestration_turn_receipt(wake_id,task_id,created_at) VALUES(?,?,?)")
                .bind(wake_id).bind(&input.task_id).bind(&input.created_at).execute(&mut *transaction).await?;
            if receipt.rows_affected() == 1 {
                let charged = sqlx::query("UPDATE task_coordination SET turn_count=turn_count+1,updated_at=? WHERE task_id=? AND revoked_at IS NULL AND team_stale=0 AND turn_count<max_turns")
                    .bind(&input.created_at).bind(&input.task_id).execute(&mut *transaction).await?;
                if charged.rows_affected() != 1 {
                    return Err(DbError::CoordinationTurnBudgetExhausted);
                }
            }
        }
        let execution = Self::create_execution_in_tx(&mut transaction, &input, None).await?;
        super::batch_report_repair::bind_coordinator(&mut transaction, wake_id, &execution).await?;
        let event = DomainEventRepo::append_event_in_tx(self, &mut transaction, &event).await?;
        transaction.commit().await?;
        Ok((execution, event))
    }

    async fn get_task_id(&self, id: &str) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar("SELECT task_id FROM execution WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    async fn get_by_id(&self, id: &str) -> Result<Option<Execution>> {
        sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .map(map_execution)
            .transpose()
    }

    async fn has_historical_session_ambiguity(&self, execution_id: &str) -> Result<bool> {
        let marked: i64 = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1
                 FROM execution_session_migration_issue
                 WHERE execution_id = ?
                   AND issue_kind = 'historical_session_ambiguous'
             )",
        )
        .bind(execution_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(marked != 0)
    }

    async fn stats_by_agent(&self, agent_id: &str) -> Result<AgentExecutionStats> {
        let row = sqlx::query(
            "SELECT \
                COUNT(*) AS total_runs, \
                COALESCE(SUM(CASE WHEN status = 'completed' THEN 1 ELSE 0 END), 0) AS completed_runs, \
                AVG(CASE \
                    WHEN status != 'running' \
                    THEN (JULIANDAY(updated_at) - JULIANDAY(created_at)) * 86400000 \
                    ELSE NULL \
                END) AS avg_duration_ms \
             FROM execution \
             WHERE agent_id = ?",
        )
        .bind(agent_id)
        .fetch_one(&self.pool)
        .await?;

        let total_runs: i64 = row.try_get("total_runs")?;
        let completed_runs: i64 = row.try_get("completed_runs")?;
        let avg_duration_ms = row
            .try_get::<Option<f64>, _>("avg_duration_ms")?
            .map(|duration| duration.round() as i64);
        let success_rate = if total_runs > 0 {
            Some(completed_runs as f64 / total_runs as f64)
        } else {
            None
        };

        Ok(AgentExecutionStats {
            total_runs,
            avg_duration_ms,
            success_rate,
        })
    }

    async fn list_by_task(&self, task_id: &str, page: PageRequest) -> Result<Page<Execution>> {
        let offset = decode_offset(&page.cursor)?;
        let sql = format!(
            "SELECT * FROM execution WHERE task_id = ? ORDER BY {} LIMIT ? OFFSET ?",
            order_clause_without_priority(&page)
        );
        let rows = sqlx::query(&sql)
            .bind(task_id)
            .bind(limit(&page) + 1)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        let items = rows
            .into_iter()
            .map(map_execution)
            .collect::<Result<Vec<_>>>()?;
        let total = if page.include_total {
            Some(
                sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM execution WHERE task_id = ?")
                    .bind(task_id)
                    .fetch_one(&self.pool)
                    .await?,
            )
        } else {
            None
        };
        page_from_items(items, &page, offset, total)
    }

    async fn list_latest_executions_for_tasks(&self, task_ids: &[&str]) -> Result<Vec<Execution>> {
        if task_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = sqlx::QueryBuilder::<Sqlite>::new(
            "SELECT * FROM (
                SELECT execution.*,
                       ROW_NUMBER() OVER (
                           PARTITION BY task_id
                           ORDER BY created_at DESC, id DESC
                       ) AS rn
                FROM execution
                WHERE work_unit_id IS NULL AND task_id IN (",
        );
        let mut separated = query.separated(", ");
        for task_id in task_ids {
            separated.push_bind(*task_id);
        }
        separated.push_unseparated(
            ")
            ) ranked
            WHERE rn = 1
            ORDER BY task_id ASC",
        );
        let rows = query.build().fetch_all(&self.pool).await?;
        rows.into_iter().map(map_execution).collect()
    }

    async fn list_work_unit_auto_recovery_candidates(&self) -> Result<Vec<Execution>> {
        let rows = sqlx::query(
            "SELECT * FROM execution
             WHERE work_unit_id IS NOT NULL
               AND EXISTS (
                   SELECT 1 FROM work_unit w
                   WHERE w.id = execution.work_unit_id AND w.task_id = execution.task_id
                     AND w.status = 'open' AND w.version = execution.work_unit_version
                     AND w.role = execution.role
                     AND w.assigned_actor_kind = execution.actor_kind
                     AND w.assigned_actor_id = execution.actor_id
               )
               AND status = 'cancelled'
               AND resume_policy = 'auto'
               AND stop_reason IN ('crash_recovery', 'graceful_shutdown')
               AND NOT EXISTS (
                   SELECT 1 FROM execution newer
                   WHERE newer.work_unit_id = execution.work_unit_id
                     AND (newer.created_at > execution.created_at
                          OR (newer.created_at = execution.created_at
                              AND newer.id > execution.id))
               )
               AND NOT EXISTS (
                   SELECT 1 FROM execution child
                   WHERE child.parent_execution_id = execution.id
               )
             ORDER BY created_at ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(map_execution).collect()
    }

    async fn list_work_unit_recovery_required_candidates(&self) -> Result<Vec<Execution>> {
        let rows = sqlx::query(
            "SELECT * FROM execution
             WHERE work_unit_id IS NOT NULL
               AND EXISTS (
                   SELECT 1 FROM work_unit w
                   WHERE w.id = execution.work_unit_id AND w.task_id = execution.task_id
                     AND w.status = 'open' AND w.version = execution.work_unit_version
                     AND w.role = execution.role
                     AND w.assigned_actor_kind = execution.actor_kind
                     AND w.assigned_actor_id = execution.actor_id
               )
               AND status = 'cancelled'
               AND resume_policy IN ('auto', 'manual')
               AND stop_reason IN ('crash_recovery', 'agent_timeout', 'graceful_shutdown')
               AND NOT EXISTS (
                   SELECT 1 FROM execution newer
                   WHERE newer.work_unit_id = execution.work_unit_id
                     AND (newer.created_at > execution.created_at
                          OR (newer.created_at = execution.created_at
                              AND newer.id > execution.id))
               )
               AND NOT EXISTS (
                   SELECT 1 FROM execution child
                   WHERE child.parent_execution_id = execution.id
               )
             ORDER BY created_at ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(map_execution).collect()
    }

    async fn list_pending_provider_starts(&self) -> Result<Vec<Execution>> {
        let rows = sqlx::query(
            "SELECT e.* FROM execution e
             JOIN domain_event pending
               ON pending.entity_type = 'execution'
              AND pending.entity_id = e.id
              AND pending.event_type = 'execution.provider_start_pending'
              AND pending.dedupe_key = 'execution.provider_start_pending:' || e.id
             WHERE e.work_unit_id IS NOT NULL
               AND e.actor_kind = 'agent'
               AND e.agent_id = e.actor_id
               AND e.status = 'running'
               AND NOT EXISTS (
                   SELECT 1 FROM domain_event attempt
                   WHERE attempt.entity_type = 'execution'
                     AND attempt.entity_id = e.id
                     AND attempt.event_type = 'execution.provider_start_attempted'
                     AND attempt.dedupe_key = 'execution.provider_start_attempted:' || e.id
               )
             ORDER BY pending.sequence ASC, e.id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(map_execution).collect()
    }

    async fn is_provider_start_pending(&self, execution_id: &str) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM execution e
                WHERE e.id = ? AND e.work_unit_id IS NOT NULL
                  AND e.actor_kind = 'agent' AND e.agent_id = e.actor_id
                  AND e.status = 'running'
                  AND EXISTS (
                      SELECT 1 FROM domain_event pending
                      WHERE pending.entity_type = 'execution'
                        AND pending.entity_id = e.id
                        AND pending.event_type = 'execution.provider_start_pending'
                        AND pending.dedupe_key = 'execution.provider_start_pending:' || e.id
                  )
                  AND NOT EXISTS (
                      SELECT 1 FROM domain_event attempt
                      WHERE attempt.entity_type = 'execution'
                        AND attempt.entity_id = e.id
                        AND attempt.event_type = 'execution.provider_start_attempted'
                        AND attempt.dedupe_key = 'execution.provider_start_attempted:' || e.id
                  )
            )",
        )
        .bind(execution_id)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    async fn fail_pending_provider_start(
        &self,
        execution_id: &str,
        update: UpdateExecution,
        event: CreateDomainEvent,
    ) -> Result<PendingProviderStartFailure> {
        if update.id != execution_id
            || update.status != Some(ExecutionStatus::Failed)
            || event.event_type != "execution.failed"
            || event.entity_type != "execution"
            || event.entity_id != execution_id
        {
            return Err(DbError::Check(
                "pending provider Start failure must target its exact Execution".to_owned(),
            ));
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(execution_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(map_execution)
            .transpose()?
            .ok_or(DbError::NotFound)?;
        if execution.status != ExecutionStatus::Running {
            tx.commit().await?;
            return Ok(PendingProviderStartFailure::NotRunning(execution));
        }

        let attempt_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM domain_event
                WHERE entity_type = 'execution'
                  AND entity_id = ?
                  AND event_type = 'execution.provider_start_attempted'
                  AND dedupe_key = 'execution.provider_start_attempted:' || ?
            )",
        )
        .bind(execution_id)
        .bind(execution_id)
        .fetch_one(&mut *tx)
        .await?;
        if attempt_exists {
            let rejected_outcome_is_exact: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM domain_event AS outcome
                    WHERE outcome.dedupe_key = 'execution.provider_start_rejected:' || ?
                      AND outcome.event_type = 'execution.provider_start_rejected'
                      AND outcome.entity_type = 'execution'
                      AND outcome.entity_id = ?
                      AND outcome.actor_type = ?
                      AND outcome.actor_id IS ?
                      AND outcome.scope_type = 'task'
                      AND outcome.scope_id = ?
                      AND outcome.correlation_id = ?
                      AND outcome.causation_id IS ?
                      AND outcome.causation_depth = ?
                      AND NOT EXISTS (
                          SELECT 1 FROM domain_event AS competing
                          WHERE competing.entity_type = 'execution'
                            AND competing.entity_id = outcome.entity_id
                            AND competing.event_type IN (
                                'execution.provider_start_accepted',
                                'execution.provider_start_uncertain'
                            )
                      )
                )",
            )
            .bind(execution_id)
            .bind(execution_id)
            .bind(
                execution
                    .actor_ref()
                    .as_ref()
                    .map(|actor| actor.kind().to_string())
                    .unwrap_or_default(),
            )
            .bind(
                execution
                    .actor_ref()
                    .as_ref()
                    .map(|actor| actor.id().to_owned()),
            )
            .bind(&execution.task_id)
            .bind(&execution.id)
            .bind(&execution.parent_execution_id)
            .bind(i64::from(execution.parent_execution_id.is_some()))
            .fetch_one(&mut *tx)
            .await?;
            if !rejected_outcome_is_exact {
                tx.commit().await?;
                return Ok(PendingProviderStartFailure::Attempted(execution));
            }
        }

        let pending_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM domain_event
                WHERE entity_type = 'execution'
                  AND entity_id = ?
                  AND event_type = 'execution.provider_start_pending'
                  AND dedupe_key = 'execution.provider_start_pending:' || ?
            )",
        )
        .bind(execution_id)
        .bind(execution_id)
        .fetch_one(&mut *tx)
        .await?;
        if !pending_exists {
            tx.commit().await?;
            return Ok(PendingProviderStartFailure::NotPending(execution));
        }

        let updated = update_execution_in_tx(&mut tx, update).await?;
        let committed_event = DomainEventRepo::append_event_in_tx(self, &mut tx, &event).await?;
        tx.commit().await?;
        Ok(PendingProviderStartFailure::Resolved(
            Box::new(updated),
            committed_event,
        ))
    }

    async fn fail_local_provider_start_after_dispatch(
        &self,
        execution_id: &str,
        update: UpdateExecution,
        event: CreateDomainEvent,
    ) -> Result<LocalProviderStartFailure> {
        if update.id != execution_id
            || update.status != Some(ExecutionStatus::Failed)
            || event.event_type != "execution.failed"
            || event.entity_type != "execution"
            || event.entity_id != execution_id
        {
            return Err(DbError::Check(
                "local provider Start failure must target its exact Execution".to_owned(),
            ));
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(execution_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(map_execution)
            .transpose()?
            .ok_or(DbError::NotFound)?;
        if execution.status != ExecutionStatus::Running {
            tx.commit().await?;
            return Ok(LocalProviderStartFailure::NotRunning(execution));
        }

        let attempt_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM domain_event
                WHERE entity_type = 'execution'
                  AND entity_id = ?
                  AND event_type = 'execution.provider_start_attempted'
                  AND dedupe_key = 'execution.provider_start_attempted:' || ?
            )",
        )
        .bind(execution_id)
        .bind(execution_id)
        .fetch_one(&mut *tx)
        .await?;
        if !attempt_exists {
            tx.commit().await?;
            return Ok(LocalProviderStartFailure::NotAccepted(execution));
        }

        let accepted_outcome_is_exact: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM domain_event AS outcome
                WHERE outcome.dedupe_key = 'execution.provider_start_accepted:' || ?
                  AND outcome.event_type = 'execution.provider_start_accepted'
                  AND outcome.entity_type = 'execution'
                  AND outcome.entity_id = ?
                  AND outcome.actor_type = ?
                  AND outcome.actor_id IS ?
                  AND outcome.scope_type = 'task'
                  AND outcome.scope_id = ?
                  AND outcome.correlation_id = ?
                  AND outcome.causation_id IS ?
                  AND outcome.causation_depth = ?
                  AND NOT EXISTS (
                      SELECT 1 FROM domain_event AS competing
                      WHERE competing.entity_type = 'execution'
                        AND competing.entity_id = outcome.entity_id
                        AND competing.event_type IN (
                            'execution.provider_start_rejected',
                            'execution.provider_start_uncertain'
                        )
                  )
            )",
        )
        .bind(execution_id)
        .bind(execution_id)
        .bind(
            execution
                .actor_ref()
                .as_ref()
                .map(|actor| actor.kind().to_string())
                .unwrap_or_default(),
        )
        .bind(
            execution
                .actor_ref()
                .as_ref()
                .map(|actor| actor.id().to_owned()),
        )
        .bind(&execution.task_id)
        .bind(&execution.id)
        .bind(&execution.parent_execution_id)
        .bind(i64::from(execution.parent_execution_id.is_some()))
        .fetch_one(&mut *tx)
        .await?;
        if !accepted_outcome_is_exact {
            tx.commit().await?;
            return Ok(LocalProviderStartFailure::NotAccepted(execution));
        }

        let updated = update_execution_in_tx(&mut tx, update).await?;
        let committed_event = DomainEventRepo::append_event_in_tx(self, &mut tx, &event).await?;
        tx.commit().await?;
        Ok(LocalProviderStartFailure::Failed(
            Box::new(updated),
            committed_event,
        ))
    }

    async fn fail_running_unless_provider_start_pending(
        &self,
        execution_id: &str,
        update: UpdateExecution,
        event: CreateDomainEvent,
    ) -> Result<RunningExecutionFailure> {
        if update.id != execution_id
            || update.status != Some(ExecutionStatus::Failed)
            || event.event_type != "execution.failed"
            || event.entity_type != "execution"
            || event.entity_id != execution_id
        {
            return Err(DbError::Check(
                "running Execution failure must target its exact Execution".to_owned(),
            ));
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(execution_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(map_execution)
            .transpose()?
            .ok_or(DbError::NotFound)?;
        if execution.status != ExecutionStatus::Running {
            tx.commit().await?;
            return Ok(RunningExecutionFailure::NotRunning(execution));
        }

        let provider_start_pending: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM domain_event pending
                WHERE pending.entity_type = 'execution'
                  AND pending.entity_id = ?
                  AND pending.event_type = 'execution.provider_start_pending'
                  AND pending.dedupe_key = 'execution.provider_start_pending:' || ?
                  AND NOT EXISTS (
                      SELECT 1 FROM domain_event attempt
                      WHERE attempt.entity_type = 'execution'
                        AND attempt.entity_id = pending.entity_id
                        AND attempt.event_type = 'execution.provider_start_attempted'
                        AND attempt.dedupe_key = 'execution.provider_start_attempted:' || pending.entity_id
                  )
            )",
        )
        .bind(execution_id)
        .bind(execution_id)
        .fetch_one(&mut *tx)
        .await?;
        if provider_start_pending {
            tx.commit().await?;
            return Ok(RunningExecutionFailure::Pending(execution));
        }

        let updated = update_execution_in_tx(&mut tx, update).await?;
        let committed_event = DomainEventRepo::append_event_in_tx(self, &mut tx, &event).await?;
        tx.commit().await?;
        Ok(RunningExecutionFailure::Failed(
            Box::new(updated),
            committed_event,
        ))
    }

    async fn claim_provider_start_checked(
        &self,
        execution_id: &str,
        attempt_event: CreateDomainEvent,
        capture: Option<crate::CaptureStartCheck>,
    ) -> Result<ProviderStartClaim> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(execution_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(map_execution)
            .transpose()?
            .ok_or(DbError::NotFound)?;
        if execution.status != ExecutionStatus::Running
            || !matches!(execution.actor_ref(), Some(ActorRef::Agent(_)))
            || execution.agent_id.as_deref() != execution.actor_ref().as_ref().map(ActorRef::id)
            || !provider_start_event_matches_execution(
                &attempt_event,
                &execution,
                "execution.provider_start_attempted",
            )
        {
            return Err(DbError::Check(
                "provider start claim requires the exact Running Agent WorkUnit Execution"
                    .to_owned(),
            ));
        }

        let attempt_key = format!("execution.provider_start_attempted:{execution_id}");
        if let Some(existing_attempt) =
            sqlx::query("SELECT * FROM domain_event WHERE dedupe_key = ?")
                .bind(&attempt_key)
                .fetch_optional(&mut *tx)
                .await?
        {
            if !provider_start_event_semantics_match(&existing_attempt, &attempt_event)? {
                return Err(DbError::Check(
                    "provider start attempt receipt conflicts with its Execution".to_owned(),
                ));
            }
            let mut disposition = None;
            for (event_type, claim) in [
                (
                    "execution.provider_start_accepted",
                    ProviderStartClaim::Accepted,
                ),
                (
                    "execution.provider_start_rejected",
                    ProviderStartClaim::Rejected,
                ),
                (
                    "execution.provider_start_uncertain",
                    ProviderStartClaim::Uncertain,
                ),
            ] {
                let outcome_key = format!("{event_type}:{execution_id}");
                if let Some(outcome) = sqlx::query(
                    "SELECT event_type, entity_type, entity_id, actor_type, actor_id,
                            scope_type, scope_id, correlation_id, causation_id,
                            causation_depth, dedupe_key
                     FROM domain_event WHERE dedupe_key = ?",
                )
                .bind(&outcome_key)
                .fetch_optional(&mut *tx)
                .await?
                {
                    let actor = execution.actor_ref();
                    let identity_matches = outcome.try_get::<String, _>("event_type")?
                        == event_type
                        && outcome.try_get::<String, _>("entity_type")? == "execution"
                        && outcome.try_get::<String, _>("entity_id")? == execution.id
                        && outcome.try_get::<String, _>("actor_type")?
                            == actor
                                .as_ref()
                                .map(|actor| actor.kind().to_string())
                                .unwrap_or_default()
                        && outcome.try_get::<Option<String>, _>("actor_id")?
                            == actor.as_ref().map(|actor| actor.id().to_owned())
                        && outcome.try_get::<String, _>("scope_type")? == "task"
                        && outcome.try_get::<String, _>("scope_id")? == execution.task_id
                        && outcome.try_get::<String, _>("correlation_id")? == execution.id
                        && outcome.try_get::<Option<String>, _>("causation_id")?
                            == execution.parent_execution_id
                        && outcome.try_get::<i64, _>("causation_depth")?
                            == i64::from(execution.parent_execution_id.is_some())
                        && outcome.try_get::<Option<String>, _>("dedupe_key")? == Some(outcome_key);
                    if !identity_matches || disposition.is_some() {
                        return Err(DbError::Check(
                            "provider start outcome receipt conflicts with its Execution"
                                .to_owned(),
                        ));
                    }
                    disposition = Some(claim);
                }
            }
            tx.commit().await?;
            return Ok(disposition.unwrap_or(ProviderStartClaim::Uncertain));
        }

        let task_is_cancelled: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM task_lifecycle
                WHERE task_id = ? AND state = 'cancelled'
            )",
        )
        .bind(&execution.task_id)
        .fetch_one(&mut *tx)
        .await?;
        if task_is_cancelled {
            tx.commit().await?;
            return Ok(ProviderStartClaim::TaskCancelled);
        }

        let plan_apply_incomplete: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM project_plan_import_task i
                WHERE i.task_id=? AND NOT EXISTS(
                    SELECT 1 FROM project_plan_proposal_task pt
                    JOIN project_plan_proposal p ON p.id=pt.proposal_id
                    WHERE pt.project_id=i.project_id AND pt.task_id=i.task_id
                      AND pt.import_key=i.import_key AND p.state='applied'
                      AND p.applied_version IS NOT NULL
                      AND i.import_key='proposal:'||p.id||':node:'||pt.node_key
                )
            )",
        )
        .bind(&execution.task_id)
        .fetch_one(&mut *tx)
        .await?;
        if plan_apply_incomplete {
            return Err(DbError::ProjectPlanApplyIncomplete);
        }
        let task_dispatch_state: Option<String> =
            sqlx::query_scalar("SELECT state FROM task_dispatch WHERE task_id = ?")
                .bind(&execution.task_id)
                .fetch_optional(&mut *tx)
                .await?;
        if matches!(task_dispatch_state.as_deref(), Some("paused" | "cancelled")) {
            tx.commit().await?;
            return Ok(ProviderStartClaim::TaskPaused);
        }

        let project_dependency_unsatisfied: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM project_task_dependency_readiness WHERE task_id=? AND satisfied=0)",
        )
        .bind(&execution.task_id)
        .fetch_one(&mut *tx)
        .await?;
        if project_dependency_unsatisfied {
            return Err(DbError::ProjectDependencyUnsatisfied);
        }

        let project_batch = sqlx::query(
            "SELECT b.state,p.version=b.graph_version AS graph_current,
                    EXISTS(SELECT 1 FROM project_member m WHERE m.project_id=b.project_id
                        AND m.user_id=b.authorized_by AND m.role IN ('owner','admin')) AS author_current,
                    EXISTS(SELECT 1 FROM project_member owner_membership
                        JOIN project project_row ON project_row.id=owner_membership.project_id
                        WHERE owner_membership.project_id=b.project_id
                          AND owner_membership.user_id=project_row.owner_id
                          AND owner_membership.role='owner') AS owner_current,
                    bt.state AS task_state,
                    EXISTS(SELECT 1 FROM task_coordination c
                     WHERE c.task_id=bt.task_id AND bt.coordination_snapshot_json IS NOT NULL
                       AND EXISTS(SELECT 1 FROM task t WHERE t.id=bt.task_id AND t.project_id=b.project_id
                         AND t.title=json_extract(bt.coordination_snapshot_json,'$.task_title')
                         AND t.description IS json_extract(bt.coordination_snapshot_json,'$.task_description')
                         AND t.repo_id IS json_extract(bt.coordination_snapshot_json,'$.task_repo_id')
                         AND t.parent_task_id IS json_extract(bt.coordination_snapshot_json,'$.task_parent_task_id'))
                       AND c.mode='prepare_and_execute' AND c.revoked_at IS NULL AND c.team_stale=0
                       AND c.authorization_version=json_extract(bt.coordination_snapshot_json,'$.authorization_version')
                       AND c.team_generation=json_extract(bt.coordination_snapshot_json,'$.team_generation')
                       AND c.team_digest=json_extract(bt.coordination_snapshot_json,'$.team_digest')
                       AND c.envelope_digest=json_extract(bt.coordination_snapshot_json,'$.envelope_digest')
                       AND c.coordinator_task_role_id=json_extract(bt.coordination_snapshot_json,'$.role_id')
                       AND c.coordinator_actor_kind=json_extract(bt.coordination_snapshot_json,'$.actor_kind')
                       AND c.coordinator_actor_id=json_extract(bt.coordination_snapshot_json,'$.actor_id')
                       AND c.authorization_version=link.authorization_version
                       AND EXISTS(SELECT 1 FROM project_plan_batch_coordination_authorization a
                         WHERE a.batch_id=link.batch_id AND a.task_id=link.task_id
                          AND a.authorization_version=link.authorization_version
                          AND a.expected_graph_version=b.graph_version)
                       AND c.requested_by=b.authorized_by) AS coordinator_current
             FROM project_plan_batch_execution link
             JOIN project_plan_batch b ON b.id=link.batch_id
             JOIN project_plan p ON p.project_id=b.project_id
             JOIN project_plan_batch_task bt ON bt.batch_id=link.batch_id AND bt.task_id=link.task_id
             WHERE link.execution_id=?",
        )
        .bind(&execution.id)
        .fetch_optional(&mut *tx)
        .await?;
        let has_batch_link = project_batch.is_some();
        if let Some(batch) = project_batch {
            let state: String = batch.try_get("state")?;
            let graph_current: bool = batch.try_get("graph_current")?;
            let author_current: bool = batch.try_get("author_current")?;
            let owner_current: bool = batch.try_get("owner_current")?;
            let task_state: String = batch.try_get("task_state")?;
            let coordinator_current: bool = batch.try_get("coordinator_current")?;
            if state == "paused" {
                tx.commit().await?;
                return Ok(ProviderStartClaim::ProjectPlanBatchPaused);
            }
            if state != "running"
                || !graph_current
                || !author_current
                || !owner_current
                || !coordinator_current
                || !matches!(task_state.as_str(), "claimed" | "started")
            {
                return Err(DbError::ProjectPlanBatchInactive);
            }
        }

        // A missing execution link must fail closed when this Execution still
        // has an exact batch origin. This covers a wake/request race, an old
        // TaskCoordination grant after revocation, and WorkUnit descendants
        // whose exact producer is a batch-scoped plan or result Artifact.
        let unlinked_batch_origin: bool = sqlx::query_scalar(
            "WITH RECURSIVE work_unit_lineage(id,task_id,parent_work_unit_id,provenance_kind,provenance_id) AS (
                SELECT w.id,w.task_id,w.parent_work_unit_id,w.provenance_kind,w.provenance_id
                FROM work_unit w JOIN execution e ON e.work_unit_id=w.id WHERE e.id=?
                UNION
                SELECT parent.id,parent.task_id,parent.parent_work_unit_id,
                       parent.provenance_kind,parent.provenance_id
                FROM work_unit parent JOIN work_unit_lineage child
                  ON child.task_id=parent.task_id
                 AND (child.parent_work_unit_id=parent.id
                   OR (child.provenance_kind='work_unit' AND child.provenance_id=parent.id))
            )
            SELECT EXISTS(
                SELECT 1 FROM task_coordination c
                JOIN project_plan_batch_coordination_authorization a
                  ON a.task_id=c.task_id AND a.authorization_version=c.authorization_version
                WHERE c.task_id=?
            ) OR EXISTS(
                SELECT 1 FROM task_coordination_request request
                JOIN project_plan_batch_coordination_request scope ON scope.request_id=request.id
                WHERE request.execution_id=?
            ) OR EXISTS(
                SELECT 1 FROM orchestrator_wake_execution attempt
                JOIN orchestrator_wake wake ON wake.id=attempt.wake_id
                JOIN domain_event event ON event.id=wake.event_id
                JOIN project_plan_batch_coordination_request scope
                  ON scope.request_id=event.entity_id AND event.entity_type='task_coordination_request'
                WHERE attempt.execution_id=?
            ) OR EXISTS(
                SELECT 1 FROM work_unit_lineage lineage
                JOIN task_coordination_plan plan
                  ON lineage.provenance_kind='artifact' AND plan.artifact_id=lineage.provenance_id
                   AND plan.task_id=lineage.task_id
                JOIN project_plan_batch_coordination_request scope ON scope.request_id=plan.request_id
                 AND scope.task_id=lineage.task_id
            ) OR EXISTS(
                SELECT 1 FROM work_unit_lineage lineage
                JOIN artifact_execution_producer producer
                  ON lineage.provenance_kind='artifact'
                   AND producer.artifact_id=lineage.provenance_id
                   AND producer.task_id=lineage.task_id
                JOIN project_plan_batch_execution link
                  ON link.execution_id=producer.execution_id AND link.task_id=producer.task_id
            )",
        )
        .bind(&execution.id)
        .bind(&execution.task_id)
        .bind(&execution.id)
        .bind(&execution.id)
        .fetch_one(&mut *tx)
        .await?;
        if !has_batch_link && unlinked_batch_origin {
            return Err(DbError::ProjectPlanBatchInactive);
        }

        let is_orchestrator =
            execution_snapshot_has_capability_in_tx(&mut tx, &execution.id, "orchestration")
                .await?;
        if is_orchestrator {
            if execution.work_unit_id.is_some() || execution.workspace_id.is_some() {
                tx.commit().await?;
                return Ok(ProviderStartClaim::AuthorityLost);
            }
            let actor = execution.actor_ref().ok_or_else(|| {
                DbError::Check("Orchestrator claim has no exact Agent Actor".to_owned())
            })?;
            let actor_kind = actor.kind().to_string();
            let actor_id = actor.id().to_owned();
            // Orchestrator has no WorkUnit. Its exact durable Wake attempt is
            // the start authority, so bind the Wake, TaskRole snapshot,
            // Project account, Agent owner, membership, lease, and Execution
            // under this same write lock.
            let wake_authority_is_current: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1
                    FROM orchestrator_wake AS wake
                    JOIN orchestrator_wake_execution AS attempt
                      ON attempt.wake_id = wake.id
                     AND attempt.execution_id = ?
                     AND attempt.attempt_number = wake.current_attempt
                    JOIN execution AS current_execution
                      ON current_execution.id = attempt.execution_id
                    JOIN task AS current_task
                      ON current_task.id = wake.task_id
                    JOIN project AS current_project
                      ON current_project.id = current_task.project_id
                    JOIN agent_current AS current_agent
                      ON current_agent.id = wake.actor_id
                    JOIN task_role AS role
                      ON role.id = wake.task_role_id
                    JOIN task_role_capability_configuration AS configuration
                      ON configuration.task_role_id = role.id
                    JOIN execution_task_role_authority AS authority
                      ON authority.execution_id = current_execution.id
                    JOIN role_membership AS member
                      ON member.task_role_id = wake.task_role_id
                     AND member.actor_kind = wake.actor_kind
                     AND member.actor_id = wake.actor_id
                     AND member.status = 'active'
                    WHERE current_execution.id = ?
                      AND current_execution.task_id = wake.task_id
                      AND current_execution.role = role.role
                      AND current_execution.actor_kind = ?
                      AND current_execution.actor_id = ?
                      AND current_execution.agent_id = wake.actor_id
                      AND current_execution.work_unit_id IS NULL
                      AND current_execution.workspace_id IS NULL
                      AND current_task.deleted_at IS NULL
                      AND current_project.owner_id IS NOT NULL
                      AND current_project.owner_id = current_agent.owner_id
                      AND EXISTS (
                          SELECT 1 FROM project_member pm
                          WHERE pm.project_id = current_project.id
                            AND pm.user_id = current_agent.owner_id
                            AND pm.role IN ('owner', 'admin', 'member')
                      )
                      AND current_agent.paused = 0
                      AND wake.actor_kind = ?
                      AND wake.actor_id = ?
                      AND wake.state = 'leased'
                      AND wake.lease_owner IS NOT NULL
                      AND trim(wake.lease_owner) <> ''
                      AND wake.lease_until > ?
                      AND wake.current_attempt = attempt.attempt_number
                      AND wake.attempt_count >= attempt.attempt_number
                      AND attempt.state = 'start_requested'
                      AND role.task_id = wake.task_id
                      AND role.version = wake.task_role_version
                      AND authority.task_role_id = role.id
                      AND authority.task_role_version = role.version
                      AND authority.configuration_json = configuration.configuration_json
                      AND EXISTS (
                          SELECT 1 FROM json_each(configuration.configuration_json, '$.capabilities')
                          WHERE type = 'text' AND value = 'orchestration'
                      )
                      AND role.policy_json = wake.task_role_policy_json
                      AND role.coordination_mode IS wake.coordination_mode
                      AND (
                          NOT EXISTS (
                              SELECT 1 FROM task_coordination_request linked
                              WHERE linked.wake_id = wake.id
                          )
                          OR EXISTS (
                              SELECT 1
                              FROM task_coordination_request request
                              JOIN task_coordination coordination
                                ON coordination.task_id = request.task_id
                              WHERE request.wake_id = wake.id
                                AND request.task_id = wake.task_id
                                AND request.execution_id = current_execution.id
                                AND request.state = 'running'
                                AND request.mode = coordination.mode
                                AND coordination.revoked_at IS NULL
                                AND coordination.team_stale = 0
                                AND coordination.mode != 'manual'
                                AND coordination.authorization_version
                                    = request.authorization_version
                                AND (request.kind IN ('work_unit_plan','validation_findings','human_decision_resume','external_feedback') OR EXISTS(
                                    SELECT 1 FROM task_review_coordination_request_current current
                                    WHERE current.request_id=request.id
                                ))
                                AND coordination.coordinator_task_role_id = wake.task_role_id
                                AND coordination.coordinator_actor_kind = wake.actor_kind
                                AND coordination.coordinator_actor_id = wake.actor_id
                          )
                      )
                      AND json_valid(role.policy_json)
                      AND json_type(role.policy_json) = 'object'
                      AND COALESCE(json_extract(role.policy_json, '$.schema_version'), 1) = 1
                      AND COALESCE(json_extract(role.policy_json, '$.automatic_orchestration'), 1) = 1
                      AND COALESCE(json_extract(role.policy_json, '$.max_actions_per_execution'), 16)
                            BETWEEN 0 AND 16
                      AND COALESCE(json_extract(role.policy_json, '$.max_work_unit_creations_per_execution'), 4)
                            BETWEEN 0 AND 4
                      AND (
                            json_type(role.policy_json, '$.allowed_actions') IS NULL
                            OR (
                                json_type(role.policy_json, '$.allowed_actions') = 'array'
                                AND NOT EXISTS (
                                    SELECT 1 FROM json_each(role.policy_json, '$.allowed_actions') AS action
                                    WHERE action.type <> 'text'
                                       OR action.value NOT IN ('message', 'handoff', 'create_work_unit', 'proposal', 'review_findings', 'request_validation', 'ask_human')
                                )
                                AND (SELECT COUNT(*) FROM json_each(role.policy_json, '$.allowed_actions'))
                                    = (SELECT COUNT(DISTINCT action.value)
                                       FROM json_each(role.policy_json, '$.allowed_actions') AS action)
                            )
                      )
                      AND json_valid(current_execution.executor_config_snapshot_json)
                      AND json_extract(current_execution.executor_config_snapshot_json,
                                       '$.pr6_orchestrator_wake.wake_id') = wake.id
                      AND json_extract(current_execution.executor_config_snapshot_json,
                                       '$.pr6_orchestrator_wake.task_role_version') = wake.task_role_version
                      AND json_extract(current_execution.executor_config_snapshot_json,
                                       '$.pr6_orchestrator_wake.task_role_policy_json') = wake.task_role_policy_json
                )",
            )
            .bind(&execution.id)
            .bind(&execution.id)
            .bind(&actor_kind)
            .bind(&actor_id)
            .bind(&actor_kind)
            .bind(&actor_id)
            .bind(crate::now_rfc3339())
            .fetch_one(&mut *tx)
            .await?;
            if !wake_authority_is_current {
                tx.commit().await?;
                return Ok(ProviderStartClaim::AuthorityLost);
            }
        }

        let agent_id = execution.agent_id.as_deref().ok_or(DbError::NotFound)?;
        if !super::daemon::execution_daemon_authorized_in_tx(
            &mut tx,
            agent_id,
            execution.executor_config_snapshot_json.as_deref(),
        )
        .await?
        {
            tx.commit().await?;
            return Ok(ProviderStartClaim::AuthorityLost);
        }

        let paused: Option<bool> =
            sqlx::query_scalar("SELECT paused FROM agent_current WHERE id = ?")
                .bind(agent_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(paused) = paused else {
            return Err(DbError::NotFound);
        };
        if paused {
            return Err(DbError::AgentPaused {
                agent_id: agent_id.to_owned(),
            });
        }

        if !is_orchestrator && execution.workspace_id.is_some() && execution.work_unit_id.is_none()
        {
            tx.commit().await?;
            return Ok(ProviderStartClaim::AuthorityLost);
        }

        if let Some(work_unit_id) = execution.work_unit_id.as_deref() {
            let Some(work_unit_version) = execution.work_unit_version else {
                tx.commit().await?;
                return Ok(ProviderStartClaim::AuthorityLost);
            };
            let actor = execution.actor_ref().ok_or_else(|| {
                DbError::Check("provider start claim has no exact WorkUnit Actor".to_owned())
            })?;
            let actor_kind = actor.kind().to_string();
            let actor_id = actor.id().to_owned();
            // Authority may change after service preflight and while provider
            // parameters are prepared. Recheck the same exact WorkUnit and
            // TaskRole bindings under the claim's write lock.
            let work_unit_authority_is_current: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM work_unit w
                    JOIN execution_task_role_authority authority
                      ON authority.execution_id = ?
                    JOIN task_role tr ON tr.id = authority.task_role_id
                      AND tr.task_id = w.task_id AND tr.role = w.role
                    JOIN task_role_capability_configuration configuration
                      ON configuration.task_role_id = tr.id
                    JOIN role_membership rm ON rm.id = authority.membership_id
                    WHERE w.id = ? AND w.task_id = ?
                      AND w.status = 'open' AND w.version = ? AND w.role = ?
                      AND w.assigned_actor_kind = ? AND w.assigned_actor_id = ?
                      AND rm.actor_kind = ? AND rm.actor_id = ? AND rm.status = 'active'
                      AND authority.actor_kind = ? AND authority.actor_id = ?
                      AND authority.task_role_version = tr.version
                      AND authority.configuration_json = configuration.configuration_json
                      AND (w.review_approval_gate_id IS NULL OR EXISTS (
                          SELECT 1 FROM work_unit_review_line line
                          JOIN gate gate ON gate.id = w.review_approval_gate_id
                            AND gate.task_id = w.task_id
                          JOIN gate_evaluation evaluation
                            ON evaluation.gate_id = gate.id AND evaluation.task_id = gate.task_id
                           AND evaluation.outcome = 'satisfied'
                           AND evaluation.policy_revision = gate.active_policy_revision
                          JOIN gate_evaluation_input input
                            ON input.evaluation_id = evaluation.id AND input.task_id = evaluation.task_id
                           AND input.input_kind = 'review_line' AND input.input_id = line.id
                           AND input.input_version = line.revision AND input.status = 'pass'
                          WHERE line.id = w.review_approval_line_id
                            AND line.task_id = w.task_id AND line.latest_verdict = 'pass'
                            AND line.current_result_execution_id IS NOT NULL
                            AND evaluation.id = (
                                SELECT latest.id FROM gate_evaluation latest
                                WHERE latest.gate_id = gate.id
                                ORDER BY latest.evaluated_at DESC, latest.id DESC LIMIT 1
                            )
                      ))
                      AND (
                          NOT EXISTS (
                              SELECT 1 FROM work_unit planned
                              JOIN artifact plan_artifact
                                ON plan_artifact.id = planned.provenance_id
                               AND plan_artifact.task_id = planned.task_id
                               AND plan_artifact.kind = 'work_unit_plan'
                              WHERE planned.id = w.id
                                AND planned.provenance_kind = 'artifact'
                          )
                          OR EXISTS (
                              SELECT 1 FROM task_coordination coordination
                              WHERE coordination.task_id = w.task_id
                                AND coordination.revoked_at IS NULL
                                AND coordination.team_stale = 0
                          )
                      )
                      AND ? IS (
                          SELECT primary_scope.workspace_id
                          FROM task current_task
                          JOIN workspace_scope primary_scope
                            ON primary_scope.work_unit_id = w.id
                           AND primary_scope.task_id = w.task_id
                           AND primary_scope.scope_kind = 'work_unit'
                          JOIN workspace primary_workspace
                            ON primary_workspace.id = primary_scope.workspace_id
                           AND primary_workspace.task_id = primary_scope.task_id
                          WHERE current_task.id = w.task_id
                            AND w.requires_integration = 1
                            AND primary_workspace.repo_id = current_task.repo_id
                            AND (NOT EXISTS (
                                SELECT 1 FROM work_unit_repository selected
                                WHERE selected.work_unit_id = w.id
                            ) OR EXISTS (
                                SELECT 1 FROM work_unit_repository selected
                                WHERE selected.work_unit_id = w.id
                                  AND selected.repo_id = current_task.repo_id
                            ))
                            AND (
                                (primary_scope.workspace_group_id IS NULL AND NOT EXISTS (
                                    SELECT 1 FROM workspace_group group_row
                                    WHERE group_row.work_unit_id = w.id
                                ))
                                OR EXISTS (
                                    SELECT 1 FROM workspace_group group_row
                                    WHERE group_row.id = primary_scope.workspace_group_id
                                      AND group_row.task_id = w.task_id
                                      AND group_row.work_unit_id = w.id
                                )
                            )
                          LIMIT 1
                      )
                )",
            )
            .bind(&execution.id)
            .bind(work_unit_id)
            .bind(&execution.task_id)
            .bind(work_unit_version)
            .bind(&execution.role)
            .bind(&actor_kind)
            .bind(&actor_id)
            .bind(&actor_kind)
            .bind(&actor_id)
            .bind(&actor_kind)
            .bind(&actor_id)
            .bind(execution.workspace_id.as_deref())
            .fetch_one(&mut *tx)
            .await?;
            if !work_unit_authority_is_current {
                tx.commit().await?;
                return Ok(ProviderStartClaim::AuthorityLost);
            }
        }

        if let Some(work_unit_id) = execution.work_unit_id.as_deref() {
            let repository_lease_required: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM work_unit
                    WHERE id = ? AND task_id = ? AND requires_integration = 1
                      AND NOT EXISTS (
                          SELECT 1 FROM execution_task_role_authority authority
                          JOIN json_each(authority.capabilities_json) capability
                          WHERE authority.execution_id = ?
                            AND capability.type = 'text'
                            AND capability.value = 'formal_review'
                      )
                )",
            )
            .bind(work_unit_id)
            .bind(&execution.task_id)
            .bind(&execution.id)
            .fetch_one(&mut *tx)
            .await?;
            if repository_lease_required {
                let actor_id = execution
                    .actor_ref()
                    .map(|actor| actor.id().to_owned())
                    .ok_or_else(|| {
                        DbError::Check(
                            "provider start claim has no exact Workspace Actor".to_owned(),
                        )
                    })?;
                let lease_is_current: bool = sqlx::query_scalar(
                    "WITH expected AS (
                    SELECT workspace.id AS workspace_id, repository.repo_id,
                           scope.workspace_group_id, task.project_id,
                           CASE WHEN workspace.id IS NOT NULL
                                  AND workspace.status = 'ready'
                                  AND (
                                      (scope.workspace_group_id IS NULL AND NOT EXISTS (
                                          SELECT 1 FROM workspace_group group_row
                                          WHERE group_row.work_unit_id = unit.id
                                      ))
                                      OR EXISTS (
                                          SELECT 1 FROM workspace_group group_row
                                          WHERE group_row.id = scope.workspace_group_id
                                            AND group_row.task_id = task.id
                                            AND group_row.work_unit_id = unit.id
                                      )
                                  )
                                THEN 1 ELSE 0 END AS scope_is_current,
                           COALESCE(workspace.before_sha, repo.default_branch) AS base_ref
                    FROM work_unit unit
                    JOIN task ON task.id = unit.task_id
                    JOIN work_unit_repository_set_revision pin
                      ON pin.work_unit_id = unit.id AND pin.task_id = unit.task_id
                    JOIN task_repository_set_revision_repo repository
                      ON repository.task_id = pin.task_id
                     AND repository.revision = pin.revision
                     AND repository.role IN ('primary', 'affected')
                    JOIN repo ON repo.id = repository.repo_id
                    LEFT JOIN workspace ON workspace.task_id = task.id
                      AND workspace.repo_id = repository.repo_id
                      AND EXISTS (
                          SELECT 1 FROM workspace_scope candidate_scope
                          WHERE candidate_scope.workspace_id = workspace.id
                            AND candidate_scope.task_id = task.id
                            AND candidate_scope.scope_kind = 'work_unit'
                            AND candidate_scope.work_unit_id = unit.id
                      )
                    LEFT JOIN workspace_scope scope
                      ON scope.workspace_id = workspace.id AND scope.task_id = task.id
                     AND scope.scope_kind = 'work_unit'
                     AND scope.work_unit_id = unit.id
                    WHERE unit.id = ? AND unit.task_id = ?
                      AND unit.requires_integration = 1
                      AND (NOT EXISTS (
                          SELECT 1 FROM work_unit_repository selected
                          WHERE selected.work_unit_id = unit.id
                      ) OR EXISTS (
                          SELECT 1 FROM work_unit_repository selected
                          WHERE selected.work_unit_id = unit.id
                            AND selected.repo_id = repository.repo_id
                      ))
                ), expected_count AS (
                    SELECT COUNT(*) AS total FROM expected
                )
                SELECT EXISTS(
                    SELECT 1 FROM expected_count
                    WHERE total > 0
                      AND total = (
                          SELECT COUNT(*) FROM workspace_lease lease
                          WHERE lease.task_id = ? AND lease.work_unit_id = ?
                            AND lease.execution_id = ? AND lease.status = 'active'
                      )
                      AND NOT EXISTS (
                          SELECT 1 FROM expected
                          WHERE scope_is_current != 1 OR NOT EXISTS (
                              SELECT 1 FROM workspace_lease lease
                              WHERE lease.project_id = expected.project_id
                                AND lease.task_id = ? AND lease.work_unit_id = ?
                                AND lease.workspace_id = expected.workspace_id
                                AND lease.execution_id = ?
                                AND lease.operation_idempotency_key = CASE
                                    WHEN expected.workspace_group_id IS NULL THEN ?
                                    ELSE ? || ':workspace:' || expected.repo_id
                                END
                                AND lease.repository_binding_id = expected.repo_id
                                AND lease.base_ref = expected.base_ref
                                AND lease.role = CASE WHEN EXISTS (
                                    SELECT 1 FROM execution_task_role_authority authority
                                    JOIN json_each(authority.capabilities_json) capability
                                    WHERE authority.execution_id = ?
                                      AND capability.type = 'text'
                                      AND capability.value = 'formal_review'
                                ) THEN 'reviewer' ELSE 'worker' END
                                AND lease.assigned_principal_type = 'agent'
                                AND lease.assigned_principal_id = ?
                                AND lease.status = 'active'
                                AND lease.expires_at > ?
                          )
                      )
                )",
                )
                .bind(work_unit_id)
                .bind(&execution.task_id)
                .bind(&execution.task_id)
                .bind(work_unit_id)
                .bind(&execution.id)
                .bind(&execution.task_id)
                .bind(work_unit_id)
                .bind(&execution.id)
                .bind(&execution.id)
                .bind(&execution.id)
                .bind(&execution.id)
                .bind(&actor_id)
                .bind(crate::now_rfc3339())
                .fetch_one(&mut *tx)
                .await?;
                if !lease_is_current {
                    tx.commit().await?;
                    return Ok(ProviderStartClaim::AuthorityLost);
                }
            }
        }

        // A missing check never consumes a permit. The live provider check
        // happens before this writer transaction. All pins and the first
        // attempt are revalidated here, after the normal Start guards.
        if let Some(check) = capture {
            if let Some(reason) = check.blocked_reason {
                sqlx::query(
                    "INSERT INTO review_capture_receipt(decision_id,execution_id,state,created_at)
                     SELECT g.decision_id,s.execution_id,?,? FROM review_development_capture g
                     JOIN review_capture_start s ON s.decision_id=g.decision_id
                     WHERE g.decision_id=? AND g.preparation_digest=? AND s.execution_id=?",
                )
                .bind(reason)
                .bind(&attempt_event.created_at)
                .bind(&check.decision_id)
                .bind(&check.preparation_digest)
                .bind(execution_id)
                .execute(&mut *tx)
                .await
                .map_err(check_error)?;
            } else {
                sqlx::query(
                    "UPDATE review_development_capture SET execution_id=?,issued_at=?
                     WHERE task_id=? AND decision_id=? AND preparation_digest=?
                       AND execution_id IS NULL AND decision_id IN (
                         SELECT decision_id FROM review_capture_start WHERE execution_id=?
                       )",
                )
                .bind(execution_id)
                .bind(&attempt_event.created_at)
                .bind(&execution.task_id)
                .bind(&check.decision_id)
                .bind(&check.preparation_digest)
                .bind(execution_id)
                .execute(&mut *tx)
                .await
                .map_err(check_error)?;
            }
        }
        DomainEventRepo::append_event_in_tx(self, &mut tx, &attempt_event).await?;
        tx.commit().await?;
        Ok(ProviderStartClaim::Claimed)
    }

    async fn record_provider_start_outcome(
        &self,
        execution_id: &str,
        outcome_event: CreateDomainEvent,
    ) -> Result<DomainEvent> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(execution_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(map_execution)
            .transpose()?
            .ok_or(DbError::NotFound)?;
        let allowed = matches!(
            outcome_event.event_type.as_str(),
            "execution.provider_start_accepted"
                | "execution.provider_start_rejected"
                | "execution.provider_start_uncertain"
        );
        if !allowed
            || !provider_start_event_matches_execution(
                &outcome_event,
                &execution,
                &outcome_event.event_type,
            )
        {
            return Err(DbError::Check(
                "provider start outcome requires its exact Execution identity".to_owned(),
            ));
        }
        let attempt_key = format!("execution.provider_start_attempted:{execution_id}");
        let has_attempt: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM domain_event WHERE dedupe_key = ?
                 AND event_type = 'execution.provider_start_attempted'
                 AND entity_type = 'execution' AND entity_id = ?)",
        )
        .bind(&attempt_key)
        .bind(execution_id)
        .fetch_one(&mut *tx)
        .await?;
        if !has_attempt {
            return Err(DbError::Check(
                "provider start outcome has no durable attempt receipt".to_owned(),
            ));
        }
        for event_type in [
            "execution.provider_start_accepted",
            "execution.provider_start_rejected",
            "execution.provider_start_uncertain",
        ] {
            let outcome_key = format!("{event_type}:{execution_id}");
            if event_type != outcome_event.event_type
                && sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM domain_event WHERE dedupe_key = ?)",
                )
                .bind(outcome_key)
                .fetch_one(&mut *tx)
                .await?
            {
                return Err(DbError::VersionConflict);
            }
        }
        let event = DomainEventRepo::append_event_in_tx(self, &mut tx, &outcome_event).await?;
        tx.commit().await?;
        Ok(event)
    }

    async fn list_by_task_and_role(
        &self,
        task_id: &str,
        role: &str,
        page: PageRequest,
    ) -> Result<Page<Execution>> {
        let offset = decode_offset(&page.cursor)?;
        let sql = format!(
            "SELECT * FROM execution WHERE task_id = ? AND role = ? ORDER BY {} LIMIT ? OFFSET ?",
            order_clause_without_priority(&page)
        );
        let rows = sqlx::query(&sql)
            .bind(task_id)
            .bind(role)
            .bind(limit(&page) + 1)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        let items = rows
            .into_iter()
            .map(map_execution)
            .collect::<Result<Vec<_>>>()?;
        let total = if page.include_total {
            Some(
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM execution WHERE task_id = ? AND role = ?",
                )
                .bind(task_id)
                .bind(role)
                .fetch_one(&self.pool)
                .await?,
            )
        } else {
            None
        };
        page_from_items(items, &page, offset, total)
    }

    async fn count_by_task_and_role(&self, task_id: &str, role: &str) -> Result<i64> {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM execution WHERE task_id = ? AND role = ?",
        )
        .bind(task_id)
        .bind(role)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    async fn update(&self, input: UpdateExecution) -> Result<Execution> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = update_execution_in_tx(&mut transaction, input).await?;
        transaction.commit().await?;
        Ok(updated)
    }

    async fn update_with_event(
        &self,
        input: UpdateExecution,
        event: CreateDomainEvent,
    ) -> Result<(Execution, DomainEvent)> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = update_execution_in_tx(&mut transaction, input).await?;
        let event = DomainEventRepo::append_event_in_tx(self, &mut transaction, &event).await?;
        transaction.commit().await?;
        Ok((updated, event))
    }

    async fn update_last_activity_at(&self, id: &str, timestamp: &str) -> Result<()> {
        // A delayed log flush must never rewrite a terminal receipt.
        sqlx::query("UPDATE execution SET last_activity_at = ?, updated_at = ? WHERE id = ? AND status = 'running'")
            .bind(timestamp)
            .bind(timestamp)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_stalled_running(&self, stale_before: &str) -> Result<Vec<Execution>> {
        let rows = sqlx::query(
            "SELECT e.* FROM execution e
             WHERE e.status = 'running'
               AND (
                 (e.last_activity_at IS NULL AND e.created_at < ?)
                 OR (e.last_activity_at IS NOT NULL AND e.last_activity_at < ?)
               )
               AND NOT EXISTS (
                   SELECT 1 FROM domain_event pending
                   WHERE pending.entity_type = 'execution'
                     AND pending.entity_id = e.id
                     AND pending.event_type = 'execution.provider_start_pending'
                     AND pending.dedupe_key = 'execution.provider_start_pending:' || e.id
                     AND NOT EXISTS (
                         SELECT 1 FROM domain_event attempt
                         WHERE attempt.entity_type = 'execution'
                           AND attempt.entity_id = e.id
                           AND attempt.event_type = 'execution.provider_start_attempted'
                           AND attempt.dedupe_key = 'execution.provider_start_attempted:' || e.id
                     )
               )
             ORDER BY COALESCE(e.last_activity_at, e.created_at) ASC, e.id ASC",
        )
        .bind(stale_before)
        .bind(stale_before)
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter().map(map_execution).collect()
    }

    async fn list_running(&self) -> Result<Vec<Execution>> {
        let rows = sqlx::query(
            "SELECT * FROM execution
             WHERE status = 'running'
             ORDER BY created_at ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter().map(map_execution).collect()
    }

    async fn list_running_for_daemon_not_in(
        &self,
        daemon_id: &str,
        created_before: &str,
        exclude_ids: &[String],
    ) -> Result<Vec<Execution>> {
        let rows = if exclude_ids.is_empty() {
            sqlx::query(
                "SELECT e.* FROM execution e
                 WHERE e.status = 'running'
                   AND NOT EXISTS (
                       SELECT 1 FROM domain_event pending
                       WHERE pending.entity_type = 'execution'
                         AND pending.entity_id = e.id
                         AND pending.event_type = 'execution.provider_start_pending'
                         AND pending.dedupe_key = 'execution.provider_start_pending:' || e.id
                         AND NOT EXISTS (
                             SELECT 1 FROM domain_event attempt
                             WHERE attempt.entity_type = 'execution'
                               AND attempt.entity_id = e.id
                               AND attempt.event_type = 'execution.provider_start_attempted'
                               AND attempt.dedupe_key = 'execution.provider_start_attempted:' || e.id
                         )
                   )
                   AND CASE
                         WHEN json_valid(e.executor_config_snapshot_json)
                         THEN json_extract(e.executor_config_snapshot_json, '$.resolved_daemon_id')
                       END = ?
                   AND e.created_at < ?
                 ORDER BY e.created_at ASC, e.id ASC",
            )
            .bind(daemon_id)
            .bind(created_before)
            .fetch_all(&self.pool)
            .await?
        } else {
            let placeholders = exclude_ids
                .iter()
                .map(|_| "?")
                .collect::<Vec<_>>()
                .join(", ");
            let query = format!(
                "SELECT e.* FROM execution e
                 WHERE e.status = 'running'
                   AND NOT EXISTS (
                       SELECT 1 FROM domain_event pending
                       WHERE pending.entity_type = 'execution'
                         AND pending.entity_id = e.id
                         AND pending.event_type = 'execution.provider_start_pending'
                         AND pending.dedupe_key = 'execution.provider_start_pending:' || e.id
                         AND NOT EXISTS (
                             SELECT 1 FROM domain_event attempt
                             WHERE attempt.entity_type = 'execution'
                               AND attempt.entity_id = e.id
                               AND attempt.event_type = 'execution.provider_start_attempted'
                               AND attempt.dedupe_key = 'execution.provider_start_attempted:' || e.id
                         )
                   )
                   AND CASE
                         WHEN json_valid(e.executor_config_snapshot_json)
                         THEN json_extract(e.executor_config_snapshot_json, '$.resolved_daemon_id')
                       END = ?
                   AND e.created_at < ?
                   AND e.id NOT IN ({placeholders})
                 ORDER BY e.created_at ASC, e.id ASC"
            );
            let mut query = sqlx::query(&query).bind(daemon_id).bind(created_before);
            for execution_id in exclude_ids {
                query = query.bind(execution_id);
            }
            query.fetch_all(&self.pool).await?
        };

        rows.into_iter().map(map_execution).collect()
    }

    async fn get_logs_path(&self, id: &str) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT logs_path FROM execution WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(Into::into)
    }

    async fn record_harness_session_result(
        &self,
        execution_id: &str,
        external_session_id: &str,
        updated_at: &str,
    ) -> Result<Execution> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        bind_external_session_in_tx(
            &mut transaction,
            execution_id,
            external_session_id,
            updated_at,
        )
        .await?;
        let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
            .bind(execution_id)
            .fetch_one(&mut *transaction)
            .await
            .map(super::map_execution)??;
        transaction.commit().await?;
        Ok(execution)
    }
}

async fn update_execution_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    input: UpdateExecution,
) -> Result<Execution> {
    let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
        .bind(&input.id)
        .fetch_optional(&mut **transaction)
        .await?
        .map(super::map_execution)
        .transpose()?
        .ok_or(DbError::NotFound)?;
    if let Some(status) = input.status.as_ref() {
        if !execution_transition_allowed(&execution.status, status) {
            return Err(DbError::InvalidTransition);
        }
    }
    let requested_status = input.status.clone();
    let updated_at = input.updated_at.clone();

    let mut query = sqlx::QueryBuilder::<Sqlite>::new("UPDATE execution SET ");
    let mut needs_comma = false;
    macro_rules! push_assignment {
        ($column:literal, $value:expr) => {{
            if needs_comma {
                query.push(", ");
            }
            needs_comma = true;
            query.push($column).push(" = ").push_bind($value);
        }};
    }
    if let Some(status) = input.status {
        push_assignment!("status", status.to_string());
    }
    let external_session_update = input.external_session_id.clone();
    let resolved_harness_session_id = if external_session_update
        .as_ref()
        .is_some_and(Option::is_some)
    {
        if let Some(Some(snapshot_json)) = input.executor_config_snapshot_json.as_ref() {
            super::harness_session::create_resolved_harness_session_in_tx(
                transaction,
                &execution,
                snapshot_json,
                &updated_at,
            )
            .await?
        } else {
            None
        }
    } else {
        None
    };
    if let Some(harness_session_id) = resolved_harness_session_id {
        push_assignment!("harness_session_id", harness_session_id);
    }
    if let Some(agent_message_id) = input.agent_message_id {
        push_assignment!("agent_message_id", agent_message_id);
    }
    if let Some(last_activity_at) = input.last_activity_at {
        push_assignment!("last_activity_at", last_activity_at);
    }
    if let Some(summary) = input.summary {
        push_assignment!("summary", summary);
    }
    if let Some(logs_path) = input.logs_path {
        push_assignment!("logs_path", logs_path);
    }
    if let Some(before_sha) = input.before_sha {
        push_assignment!("before_sha", before_sha);
    }
    if let Some(after_sha) = input.after_sha {
        push_assignment!("after_sha", after_sha);
    }
    if let Some(error) = input.error {
        push_assignment!("error", error);
    }
    if let Some(executor_config_snapshot_json) = input.executor_config_snapshot_json {
        // Keep the immutable snapshot whenever an explicit HarnessSession
        // may be used by recovery or a future explicit Resume operation.
        if executor_config_snapshot_json.is_some() || execution.harness_session_id.is_none() {
            push_assignment!(
                "executor_config_snapshot_json",
                executor_config_snapshot_json
            );
        }
    }
    if let Some(stop_reason) = input.stop_reason {
        push_assignment!("stop_reason", stop_reason.map(|value| value.to_string()));
    }
    if let Some(stopped_by) = input.stopped_by {
        push_assignment!("stopped_by", stopped_by);
    }
    if let Some(resume_policy) = input.resume_policy {
        push_assignment!(
            "resume_policy",
            resume_policy.map(|value| value.to_string())
        );
    }
    if let Some(stopped_at) = input.stopped_at {
        push_assignment!("stopped_at", stopped_at);
    }
    if needs_comma {
        query.push(", ");
    }
    query.push("updated_at = ").push_bind(input.updated_at);
    query.push(" WHERE id = ").push_bind(&input.id);
    query.build().execute(&mut **transaction).await?;
    if let Some(Some(external_session_id)) = external_session_update.as_ref() {
        bind_external_session_in_tx(transaction, &input.id, external_session_id, &now_rfc3339())
            .await?;
    }
    if execution.work_unit_id.is_some()
        && execution.status == ExecutionStatus::Running
        && requested_status.as_ref().is_some_and(|status| {
            matches!(
                status,
                ExecutionStatus::Completed | ExecutionStatus::Failed | ExecutionStatus::Cancelled
            )
        })
    {
        sqlx::query(
            "UPDATE workspace_lease
             SET status = 'revoked', revoked_at = ?, version = version + 1,
                 updated_at = ?
             WHERE execution_id = ? AND work_unit_id = ? AND status = 'active'",
        )
        .bind(&updated_at)
        .bind(&updated_at)
        .bind(&execution.id)
        .bind(execution.work_unit_id.as_deref())
        .execute(&mut **transaction)
        .await?;
    }
    let updated = sqlx::query("SELECT * FROM execution WHERE id = ?")
        .bind(&input.id)
        .fetch_one(&mut **transaction)
        .await
        .map(super::map_execution)??;
    Ok(updated)
}

async fn bind_external_session_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    execution_id: &str,
    external_session_id: &str,
    updated_at: &str,
) -> Result<()> {
    if external_session_id.trim().is_empty() {
        return Err(DbError::Check(
            "external HarnessSession identity cannot be empty".to_owned(),
        ));
    }
    let execution = sqlx::query("SELECT * FROM execution WHERE id = ?")
        .bind(execution_id)
        .fetch_optional(&mut **transaction)
        .await?
        .map(super::map_execution)
        .transpose()?
        .ok_or(DbError::NotFound)?;

    if execution.actor_kind == Some(ActorKind::Human) {
        return Err(DbError::Check(
            "Human Executions cannot receive an external HarnessSession identity".to_owned(),
        ));
    }

    if execution.actor_kind == Some(ActorKind::Agent) {
        let snapshot = execution
            .executor_config_snapshot_json
            .as_deref()
            .and_then(|snapshot| serde_json::from_str::<serde_json::Value>(snapshot).ok())
            .unwrap_or_default();
        if let Some(routing) = snapshot.get("routing") {
            let selected_candidate_key = routing
                .as_object()
                .and_then(|routing| routing.get("selected_candidate_key"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if selected_candidate_key.is_none() {
                return Err(DbError::Check(
                    "cannot bind external session identity before executor route resolution"
                        .to_owned(),
                ));
            }
        }
    }

    if let Some(harness_session_id) = execution.harness_session_id.as_deref() {
        let row = sqlx::query(
            "SELECT agent_id, harness_kind, external_session_id, status, workspace_id
             FROM harness_session WHERE id = ?",
        )
        .bind(harness_session_id)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or(DbError::NotFound)?;
        let session_agent_id: String = row.try_get("agent_id")?;
        let session_harness_kind: String = row.try_get("harness_kind")?;
        let existing_external: Option<String> = row.try_get("external_session_id")?;
        let status: HarnessSessionStatus = parse_enum(row.try_get::<String, _>("status")?)?;
        let session_workspace_id: Option<String> = row.try_get("workspace_id")?;
        if session_agent_id != execution.actor_id.clone().unwrap_or_default()
            || execution.actor_kind != Some(ActorKind::Agent)
        {
            return Err(DbError::Check(
                "HarnessSession does not belong to the Execution Agent".to_owned(),
            ));
        }
        if let Some(snapshot_json) = execution.executor_config_snapshot_json.as_deref() {
            let snapshot =
                serde_json::from_str::<serde_json::Value>(snapshot_json).unwrap_or_default();
            if let Some(executor_type) = snapshot
                .get("executor_type")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                if executor_type != session_harness_kind {
                    return Err(DbError::Check(
                        "HarnessSession result uses a different harness kind".to_owned(),
                    ));
                }
            }
        }
        if let Some(existing_external) = existing_external {
            if existing_external != external_session_id {
                return Err(DbError::Check(
                    "HarnessSession external identity cannot diverge".to_owned(),
                ));
            }
        }
        if !matches!(
            status,
            HarnessSessionStatus::Pending | HarnessSessionStatus::Active
        ) {
            return Err(DbError::Check(
                "HarnessSession is not usable for an executor result".to_owned(),
            ));
        }
        if session_workspace_id.is_some()
            && session_workspace_id.as_deref() != execution.workspace_id.as_deref()
        {
            return Err(DbError::Check(
                "HarnessSession workspace is incompatible with the Execution".to_owned(),
            ));
        }
        sqlx::query(
            "UPDATE harness_session
             SET external_session_id = ?, status = 'active', last_activity_at = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(external_session_id)
        .bind(updated_at)
        .bind(updated_at)
        .bind(harness_session_id)
        .execute(&mut **transaction)
        .await?;
        return Ok(());
    }

    Err(DbError::Check(
        "Execution has no exact HarnessSession authority for this external session result"
            .to_owned(),
    ))
}
