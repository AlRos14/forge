use super::*;

async fn admit_orchestrator_wake_with_autonomy_fence(
    db: &SqliteDb,
    input: CreateOrchestratorWake,
    expected_authorization_version: Option<i64>,
) -> Result<bool> {
    // The special autonomy event path is fenced under the same immediate
    // writer lock as wake insertion. A preceding classification read is not
    // enough: a batch grant may win before this transaction starts.
    let mut tx = db.pool.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(expected_version) = expected_authorization_version {
        let current: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM domain_event event
                JOIN task_coordination coordination ON coordination.task_id=?
                WHERE event.id=? AND event.sequence=?
                  AND event.event_type='task.autonomy_limits_changed'
                  AND event.entity_type='task'
                  AND event.scope_type='task' AND event.scope_id=?
                  AND json_valid(event.payload_json)
                  AND json_type(event.payload_json,'$.authorization_version')='integer'
                  AND json_extract(event.payload_json,'$.authorization_version')=?
                  AND coordination.authorization_version=?
                  AND coordination.mode!='manual'
                  AND coordination.revoked_at IS NULL AND coordination.team_stale=0
                  AND coordination.coordinator_task_role_id=?
                  AND coordination.coordinator_actor_kind=?
                  AND coordination.coordinator_actor_id=?
                  AND NOT EXISTS(
                    SELECT 1 FROM project_plan_batch_coordination_authorization origin
                    WHERE origin.task_id=coordination.task_id
                      AND origin.authorization_version=coordination.authorization_version
                  )
            )",
        )
        .bind(&input.task_id)
        .bind(&input.event_id)
        .bind(input.event_sequence)
        .bind(&input.task_id)
        .bind(expected_version)
        .bind(expected_version)
        .bind(&input.task_role_id)
        .bind(input.actor_kind.to_string())
        .bind(&input.actor_id)
        .fetch_one(&mut *tx)
        .await?;
        if !current {
            tx.rollback().await?;
            return Ok(false);
        }
    }

    if let Some(request_id) = input.coordination_request_id.as_deref() {
        let source_current: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_coordination_request request
             WHERE request.id=? AND request.task_id=? AND
              (request.kind IN ('work_unit_plan','validation_findings','human_decision_resume','external_feedback') OR EXISTS(
                SELECT 1 FROM task_review_coordination_request_current current
                WHERE current.request_id=request.id)))",
        )
        .bind(request_id)
        .bind(&input.task_id)
        .fetch_one(&mut *tx)
        .await?;
        if !source_current {
            tx.rollback().await?;
            return Ok(false);
        }
    }

    if input.actor_kind == ActorKind::Agent {
        let has_current_batch_origin: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM task_coordination coordination
                JOIN project_plan_batch_coordination_authorization origin
                  ON origin.task_id=coordination.task_id
                 AND origin.authorization_version=coordination.authorization_version
                WHERE coordination.task_id=?
            )",
        )
        .bind(&input.task_id)
        .fetch_one(&mut *tx)
        .await?;
        let input_is_batch_request =
            if let Some(request_id) = input.coordination_request_id.as_deref() {
                sqlx::query_scalar(
                    "SELECT EXISTS(
                    SELECT 1 FROM project_plan_batch_coordination_request
                    WHERE request_id=? AND task_id=?
                )",
                )
                .bind(request_id)
                .bind(&input.task_id)
                .fetch_one(&mut *tx)
                .await?
            } else {
                false
            };
        if has_current_batch_origin || input_is_batch_request {
            let exact_batch_request =
                if let Some(request_id) = input.coordination_request_id.as_deref() {
                    sqlx::query_scalar(
                        "SELECT EXISTS(
                        SELECT 1
                        FROM project_plan_batch_coordination_request scope
                        JOIN task_coordination_request request
                          ON request.id=scope.request_id AND request.task_id=scope.task_id
                        JOIN task_coordination coordination
                          ON coordination.task_id=scope.task_id
                         AND coordination.authorization_version=scope.authorization_version
                        JOIN domain_event event
                          ON event.id=? AND event.sequence=?
                         AND event.event_type='task.coordination_requested'
                         AND event.entity_type='task_coordination_request'
                         AND event.entity_id=request.id
                         AND event.scope_type='task' AND event.scope_id=request.task_id
                        WHERE scope.request_id=? AND scope.task_id=?
                          AND request.authorization_version=scope.authorization_version
                          AND coordination.coordinator_task_role_id=?
                          AND coordination.coordinator_actor_kind='agent'
                          AND coordination.coordinator_actor_id=?
                    )",
                    )
                    .bind(&input.event_id)
                    .bind(input.event_sequence)
                    .bind(request_id)
                    .bind(&input.task_id)
                    .bind(&input.task_role_id)
                    .bind(&input.actor_id)
                    .fetch_one(&mut *tx)
                    .await?
                } else {
                    false
                };
            // A queued invalid-report repair is the other exact origin. Its
            // immutable source Execution pins the batch and its grant.
            let exact_report_repair = !exact_batch_request
                && input.coordination_request_id.is_none()
                && super::batch_report_repair::load(&mut tx, &input.event_id)
                    .await?
                    .is_some_and(|repair| {
                        repair.admits(&input.task_id, &input.task_role_id, &input.actor_id)
                    });
            if !exact_batch_request && !exact_report_repair {
                // A generic Agent wake cannot inherit a Project batch grant,
                // and a stale batch request cannot become a standalone turn.
                // Only a request or repair whose source event is bound to the
                // exact current batch authorization can admit the coordinator.
                tx.rollback().await?;
                return Ok(false);
            }
        }
    }

    // A coordination wake and its request identity are one durable fact.
    // Linking them in a separate call leaves a crash window where the
    // dispatcher sees a wake with no request and falls back to generic
    // orchestration. The INSERT, conflict resolution, and request link all
    // commit under the same immediate write lock.
    let result = sqlx::query(
        "INSERT INTO orchestrator_wake (
            id, event_id, event_sequence, task_id, task_role_id,
            coordination_mode, actor_kind, actor_id, work_unit_id, correlation_id, causation_id,
            causation_depth, policy_ref, policy_version, policy_digest,
            task_role_version, task_role_policy_json, state,
            available_at, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?)
         ON CONFLICT(event_id, task_id, actor_kind, actor_id) DO NOTHING",
    )
    .bind(&input.id)
    .bind(&input.event_id)
    .bind(input.event_sequence)
    .bind(&input.task_id)
    .bind(&input.task_role_id)
    .bind(input.coordination_mode.map(|mode| mode.to_string()))
    .bind(input.actor_kind.to_string())
    .bind(&input.actor_id)
    .bind(input.work_unit_id.as_deref())
    .bind(&input.correlation_id)
    .bind(input.causation_id.as_deref())
    .bind(input.causation_depth)
    .bind(&input.policy_ref)
    .bind(input.policy_version)
    .bind(&input.policy_digest)
    .bind(input.task_role_version)
    .bind(&input.task_role_policy_json)
    .bind(&input.available_at)
    .bind(&input.created_at)
    .bind(&input.updated_at)
    .execute(&mut *tx)
    .await?;
    let inserted = result.rows_affected() == 1;

    if let Some(request_id) = input.coordination_request_id.as_deref() {
        let wake_id: String = if inserted {
            input.id.clone()
        } else {
            sqlx::query_scalar(
                "SELECT id FROM orchestrator_wake
                 WHERE event_id = ? AND task_id = ?
                   AND actor_kind = ? AND actor_id = ?",
            )
            .bind(&input.event_id)
            .bind(&input.task_id)
            .bind(input.actor_kind.to_string())
            .bind(&input.actor_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(DbError::NotFound)?
        };
        let request = sqlx::query(
            "SELECT state, wake_id FROM task_coordination_request
             WHERE id = ? AND task_id = ?",
        )
        .bind(request_id)
        .bind(&input.task_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?;
        let state: String = request.try_get("state")?;
        let linked_wake_id: Option<String> = request.try_get("wake_id")?;
        if !matches!(state.as_str(), "requested" | "running") {
            tx.rollback().await?;
            return Err(DbError::VersionConflict);
        }
        if let Some(linked_wake_id) = linked_wake_id {
            if linked_wake_id != wake_id {
                tx.rollback().await?;
                return Err(DbError::IdempotencyConflict);
            }
        } else {
            let linked = sqlx::query(
                "UPDATE task_coordination_request
                 SET wake_id = ?, version = version + 1, updated_at = ?
                 WHERE id = ? AND task_id = ? AND wake_id IS NULL",
            )
            .bind(&wake_id)
            .bind(&input.updated_at)
            .bind(request_id)
            .bind(&input.task_id)
            .execute(&mut *tx)
            .await?;
            if linked.rows_affected() != 1 {
                tx.rollback().await?;
                return Err(DbError::VersionConflict);
            }
        }
    }

    tx.commit().await?;
    Ok(inserted)
}

#[async_trait]
impl OrchestratorWakeRepo for SqliteDb {
    async fn admit_orchestrator_wake(&self, input: CreateOrchestratorWake) -> Result<bool> {
        admit_orchestrator_wake_with_autonomy_fence(self, input, None).await
    }

    async fn admit_task_autonomy_orchestrator_wake(
        &self,
        input: CreateOrchestratorWake,
        expected_authorization_version: i64,
    ) -> Result<bool> {
        admit_orchestrator_wake_with_autonomy_fence(
            self,
            input,
            Some(expected_authorization_version),
        )
        .await
    }

    async fn claim_orchestrator_wake(
        &self,
        input: ClaimOrchestratorWake,
    ) -> Result<Option<OrchestratorWake>> {
        // Claim in one SQLite write statement. A read-then-write transaction
        // can leave two WAL readers racing to upgrade their snapshots; RETURNING
        // makes the conditional claim itself the cross-process authority.
        let row = sqlx::query(
            "UPDATE orchestrator_wake
             SET state = 'leased', lease_owner = ?, lease_until = ?,
                 version = version + 1, updated_at = ?
             WHERE id = (
                 SELECT candidate.id
                 FROM orchestrator_wake candidate
                 WHERE candidate.available_at <= ?
                   AND (candidate.state = 'pending'
                        OR (candidate.state = 'leased' AND candidate.lease_until <= ?))
                   -- Leave unstarted Agent signals pending without polling
                   -- them through a lease. Existing attempts still reconcile.
                   AND (candidate.actor_kind <> 'agent' OR candidate.current_attempt IS NOT NULL
                        OR NOT EXISTS (
                            SELECT 1 FROM task_dispatch d
                            WHERE d.task_id = candidate.task_id AND d.state = 'paused'
                        ))
                   AND NOT EXISTS (
                        SELECT 1 FROM orchestrator_wake active
                        WHERE active.actor_kind = candidate.actor_kind
                          AND active.actor_id = candidate.actor_id
                          AND active.id <> candidate.id
                          AND (active.state IN ('running', 'uncertain')
                               OR (active.state = 'leased' AND active.lease_until > ?))
                   )
                 ORDER BY candidate.event_sequence ASC, candidate.id ASC
                 LIMIT 1
             )
             RETURNING *",
        )
        .bind(&input.lease_owner)
        .bind(&input.leased_until)
        .bind(&input.now)
        .bind(&input.now)
        .bind(&input.now)
        .bind(&input.now)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| map_orchestrator_wake(&row))
            .transpose()
            .map_err(Into::into)
    }

    async fn get_orchestrator_wake(&self, id: &str) -> Result<Option<OrchestratorWake>> {
        sqlx::query("SELECT * FROM orchestrator_wake WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .map(|row| map_orchestrator_wake(&row))
            .transpose()
            .map_err(Into::into)
    }

    async fn get_orchestrator_wake_by_execution(
        &self,
        execution_id: &str,
    ) -> Result<Option<(OrchestratorWake, OrchestratorWakeExecution)>> {
        let row = sqlx::query(
            "SELECT w.*, x.attempt_number AS x_attempt_number,
                    x.execution_id AS x_execution_id, x.state AS x_state,
                    x.last_error AS x_last_error, x.created_at AS x_created_at,
                    x.updated_at AS x_updated_at
             FROM orchestrator_wake w
             JOIN orchestrator_wake_execution x ON x.wake_id = w.id
             WHERE x.execution_id = ?",
        )
        .bind(execution_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            let wake = map_orchestrator_wake(&row)?;
            let execution = OrchestratorWakeExecution {
                wake_id: row.try_get("id")?,
                attempt_number: row.try_get("x_attempt_number")?,
                execution_id: row.try_get("x_execution_id")?,
                state: row.try_get("x_state")?,
                last_error: row.try_get("x_last_error")?,
                created_at: row.try_get("x_created_at")?,
                updated_at: row.try_get("x_updated_at")?,
            };
            Ok::<_, DbError>((wake, execution))
        })
        .transpose()
    }

    async fn reserve_orchestrator_wake_execution(
        &self,
        input: ReserveOrchestratorWakeExecution,
    ) -> Result<OrchestratorWakeExecution> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let wake = sqlx::query("SELECT * FROM orchestrator_wake WHERE id = ?")
            .bind(&input.wake_id)
            .fetch_optional(&mut *transaction)
            .await?
            .map(|row| map_orchestrator_wake(&row))
            .transpose()?;
        let Some(wake) = wake else {
            return Err(DbError::NotFound);
        };
        if wake.state != OrchestratorWakeState::Leased
            || wake.lease_owner.as_deref() != Some(input.lease_owner.as_str())
        {
            return Err(DbError::VersionConflict);
        }

        if let Some(attempt_number) = wake.current_attempt {
            let current = sqlx::query(
                "SELECT * FROM orchestrator_wake_execution
                 WHERE wake_id = ? AND attempt_number = ?",
            )
            .bind(&input.wake_id)
            .bind(attempt_number)
            .fetch_optional(&mut *transaction)
            .await?
            .map(|row| map_orchestrator_wake_execution(&row))
            .transpose()?;
            if let Some(current) = current {
                if matches!(
                    current.state.as_str(),
                    "reserved" | "start_requested" | "running" | "uncertain"
                ) {
                    transaction.commit().await?;
                    return Ok(current);
                }
            }
        }

        let attempt_number = wake.attempt_count + 1;
        sqlx::query(
            "INSERT INTO orchestrator_wake_execution (
                wake_id, attempt_number, execution_id, state, created_at, updated_at
             ) VALUES (?, ?, ?, 'reserved', ?, ?)",
        )
        .bind(&input.wake_id)
        .bind(attempt_number)
        .bind(&input.execution_id)
        .bind(&input.now)
        .bind(&input.now)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE orchestrator_wake
             SET attempt_count = ?, current_attempt = ?, last_error = NULL,
                 version = version + 1, updated_at = ?
             WHERE id = ? AND state = 'leased' AND lease_owner = ?",
        )
        .bind(attempt_number)
        .bind(attempt_number)
        .bind(&input.now)
        .bind(&input.wake_id)
        .bind(&input.lease_owner)
        .execute(&mut *transaction)
        .await?;
        let attempt = sqlx::query(
            "SELECT * FROM orchestrator_wake_execution
             WHERE wake_id = ? AND attempt_number = ?",
        )
        .bind(&input.wake_id)
        .bind(attempt_number)
        .fetch_one(&mut *transaction)
        .await
        .and_then(|row| map_orchestrator_wake_execution(&row))
        .map_err(DbError::from)?;
        transaction.commit().await?;
        Ok(attempt)
    }

    async fn transition_orchestrator_wake(
        &self,
        input: TransitionOrchestratorWake,
    ) -> Result<bool> {
        let mut query = sqlx::QueryBuilder::<Sqlite>::new("UPDATE orchestrator_wake SET state = ");
        query.push_bind(input.state.to_string());
        query
            .push(", lease_owner = NULL, lease_until = NULL, version = version + 1, updated_at = ");
        query.push_bind(&input.updated_at);
        if let Some(available_at) = input.available_at.as_deref() {
            query.push(", available_at = ").push_bind(available_at);
        }
        if let Some(current_attempt) = input.current_attempt {
            query
                .push(", current_attempt = ")
                .push_bind(current_attempt);
        }
        if let Some(last_error) = input.last_error.as_ref() {
            query
                .push(", last_error = ")
                .push_bind(last_error.as_deref());
        }
        query.push(" WHERE id = ").push_bind(&input.id);
        if let Some(expected_state) = input.expected_state {
            query
                .push(" AND state = ")
                .push_bind(expected_state.to_string());
        }
        if let Some(lease_owner) = input.lease_owner.as_deref() {
            query
                .push(" AND state = 'leased' AND lease_owner = ")
                .push_bind(lease_owner);
        }
        let result = query.build().execute(&self.pool).await?;
        Ok(result.rows_affected() == 1)
    }

    async fn transition_orchestrator_wake_execution(
        &self,
        input: TransitionOrchestratorWakeExecution,
    ) -> Result<bool> {
        let mut query =
            sqlx::QueryBuilder::<Sqlite>::new("UPDATE orchestrator_wake_execution SET state = ");
        query.push_bind(&input.state);
        query.push(", updated_at = ").push_bind(&input.updated_at);
        if let Some(last_error) = input.last_error.as_ref() {
            query
                .push(", last_error = ")
                .push_bind(last_error.as_deref());
        }
        query
            .push(" WHERE wake_id = ")
            .push_bind(&input.wake_id)
            .push(" AND attempt_number = ")
            .push_bind(input.attempt_number)
            .push(" AND execution_id = ")
            .push_bind(&input.execution_id);
        if let Some(expected_state) = input.expected_state.as_deref() {
            query.push(" AND state = ").push_bind(expected_state);
        }
        if let Some(lease_owner) = input.lease_owner.as_deref() {
            query
                .push(
                    " AND EXISTS (SELECT 1 FROM orchestrator_wake w
                 WHERE w.id = orchestrator_wake_execution.wake_id
                   AND w.state = 'leased' AND w.lease_owner = ",
                )
                .push_bind(lease_owner)
                .push(")");
        }
        let result = query.build().execute(&self.pool).await?;
        Ok(result.rows_affected() == 1)
    }

    async fn resolve_orchestrator_start(&self, input: ResolveOrchestratorStart) -> Result<bool> {
        if !matches!(input.state.as_str(), "running" | "failed")
            || input.wake_id.trim().is_empty()
            || input.execution_id.trim().is_empty()
            || input.lease_owner.trim().is_empty()
        {
            return Err(DbError::Check(
                "orchestrator Start resolution requires one exact lease and terminal disposition"
                    .to_owned(),
            ));
        }
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        if input.state == "running" {
            let execution_is_running: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM execution execution
                    JOIN orchestrator_wake_execution attempt
                      ON attempt.execution_id = execution.id
                    JOIN orchestrator_wake wake ON wake.id = attempt.wake_id
                    JOIN execution_task_role_authority authority
                      ON authority.execution_id = execution.id
                     AND authority.task_role_id = wake.task_role_id
                    JOIN json_each(authority.capabilities_json) capability
                    WHERE execution.id = ? AND wake.id = ?
                      AND attempt.attempt_number = ?
                      AND wake.task_id = execution.task_id
                      AND execution.status = 'running'
                      AND capability.type = 'text'
                      AND capability.value = 'orchestration'
                )",
            )
            .bind(&input.execution_id)
            .bind(&input.wake_id)
            .bind(input.attempt_number)
            .fetch_one(&mut *transaction)
            .await?;
            if !execution_is_running {
                transaction.commit().await?;
                return Ok(false);
            }
        }
        let changed_attempt = sqlx::query(
            "UPDATE orchestrator_wake_execution
             SET state = ?, last_error = ?, updated_at = ?
             WHERE wake_id = ? AND attempt_number = ? AND execution_id = ?
               AND state = 'start_requested'
               AND EXISTS (
                   SELECT 1 FROM orchestrator_wake AS wake
                   WHERE wake.id = orchestrator_wake_execution.wake_id
                     AND wake.state = 'leased'
                     AND wake.lease_owner = ?
                     AND wake.current_attempt = orchestrator_wake_execution.attempt_number
               )",
        )
        .bind(&input.state)
        .bind(&input.last_error)
        .bind(&input.updated_at)
        .bind(&input.wake_id)
        .bind(input.attempt_number)
        .bind(&input.execution_id)
        .bind(&input.lease_owner)
        .execute(&mut *transaction)
        .await?;
        if changed_attempt.rows_affected() != 1 {
            transaction.commit().await?;
            return Ok(false);
        }
        let changed_wake = sqlx::query(
            "UPDATE orchestrator_wake
             SET state = ?, lease_owner = NULL, lease_until = NULL,
                 last_error = ?, version = version + 1, updated_at = ?
             WHERE id = ? AND state = 'leased' AND lease_owner = ? AND current_attempt = ?",
        )
        .bind(&input.state)
        .bind(&input.last_error)
        .bind(&input.updated_at)
        .bind(&input.wake_id)
        .bind(&input.lease_owner)
        .bind(input.attempt_number)
        .execute(&mut *transaction)
        .await?;
        if changed_wake.rows_affected() != 1 {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction.commit().await?;
        Ok(true)
    }

    async fn reserve_orchestrator_action(
        &self,
        input: ReserveOrchestratorAction,
    ) -> Result<OrchestratorActionRecord> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO orchestrator_action (
                execution_id, action_index, action_type, action_digest, result_id,
                state, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, 'reserved', ?, ?)
             ON CONFLICT(execution_id, action_index) DO NOTHING",
        )
        .bind(&input.execution_id)
        .bind(input.action_index)
        .bind(&input.action_type)
        .bind(&input.action_digest)
        .bind(&input.result_id)
        .bind(&input.now)
        .bind(&input.now)
        .execute(&mut *transaction)
        .await?;
        let row = sqlx::query(
            "SELECT execution_id, action_index, action_type, action_digest,
                    result_id, state, created_at, updated_at
             FROM orchestrator_action WHERE execution_id = ? AND action_index = ?",
        )
        .bind(&input.execution_id)
        .bind(input.action_index)
        .fetch_one(&mut *transaction)
        .await?;
        let record = OrchestratorActionRecord {
            execution_id: row.try_get("execution_id")?,
            action_index: row.try_get("action_index")?,
            action_type: row.try_get("action_type")?,
            action_digest: row.try_get("action_digest")?,
            result_id: row.try_get("result_id")?,
            state: row.try_get("state")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        };
        if record.action_type != input.action_type || record.action_digest != input.action_digest {
            return Err(DbError::IdempotencyConflict);
        }
        transaction.commit().await?;
        Ok(record)
    }

    async fn get_orchestrator_action(
        &self,
        execution_id: &str,
        action_index: i64,
    ) -> Result<Option<OrchestratorActionRecord>> {
        let row = sqlx::query(
            "SELECT execution_id, action_index, action_type, action_digest,
                    result_id, state, created_at, updated_at
             FROM orchestrator_action WHERE execution_id = ? AND action_index = ?",
        )
        .bind(execution_id)
        .bind(action_index)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(OrchestratorActionRecord {
                execution_id: row.try_get("execution_id")?,
                action_index: row.try_get("action_index")?,
                action_type: row.try_get("action_type")?,
                action_digest: row.try_get("action_digest")?,
                result_id: row.try_get("result_id")?,
                state: row.try_get("state")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
            })
        })
        .transpose()
    }
}

fn map_orchestrator_wake(row: &SqliteRow) -> std::result::Result<OrchestratorWake, sqlx::Error> {
    Ok(OrchestratorWake {
        id: row.try_get("id")?,
        event_id: row.try_get("event_id")?,
        event_sequence: row.try_get("event_sequence")?,
        task_id: row.try_get("task_id")?,
        task_role_id: row.try_get("task_role_id")?,
        coordination_mode: row
            .try_get::<Option<String>, _>("coordination_mode")?
            .map(|value| {
                CoordinationMode::from_str(&value).map_err(|_| sqlx::Error::ColumnDecode {
                    index: "coordination_mode".to_owned(),
                    source: Box::new(std::io::Error::other("invalid coordination mode")),
                })
            })
            .transpose()?,
        actor_kind: row
            .try_get::<String, _>("actor_kind")?
            .parse()
            .map_err(|_| sqlx::Error::ColumnDecode {
                index: "actor_kind".to_owned(),
                source: Box::new(std::io::Error::other("invalid actor kind")),
            })?,
        actor_id: row.try_get("actor_id")?,
        work_unit_id: row.try_get("work_unit_id")?,
        correlation_id: row.try_get("correlation_id")?,
        causation_id: row.try_get("causation_id")?,
        causation_depth: row.try_get("causation_depth")?,
        policy_ref: row.try_get("policy_ref")?,
        policy_version: row.try_get("policy_version")?,
        policy_digest: row.try_get("policy_digest")?,
        task_role_version: row.try_get("task_role_version")?,
        task_role_policy_json: row.try_get("task_role_policy_json")?,
        state: row.try_get::<String, _>("state")?.parse().map_err(|_| {
            sqlx::Error::ColumnDecode {
                index: "state".to_owned(),
                source: Box::new(std::io::Error::other("invalid wake state")),
            }
        })?,
        available_at: row.try_get("available_at")?,
        lease_owner: row.try_get("lease_owner")?,
        lease_until: row.try_get("lease_until")?,
        attempt_count: row.try_get("attempt_count")?,
        current_attempt: row.try_get("current_attempt")?,
        last_error: row.try_get("last_error")?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn map_orchestrator_wake_execution(
    row: &SqliteRow,
) -> std::result::Result<OrchestratorWakeExecution, sqlx::Error> {
    Ok(OrchestratorWakeExecution {
        wake_id: row.try_get("wake_id")?,
        attempt_number: row.try_get("attempt_number")?,
        execution_id: row.try_get("execution_id")?,
        state: row.try_get("state")?,
        last_error: row.try_get("last_error")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}
