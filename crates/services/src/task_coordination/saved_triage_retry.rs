use super::*;
use api_types::{RetrySavedTriageRequest, SavedTriageRecovery};
use db::{DomainEventRepo, ExecutionRepo, ExecutionStatus};

fn is_budget_failure(request: &TaskCoordinationRequest) -> bool {
    request.failure_code.as_deref() == Some("coordination.rework_budget_exhausted")
        || (request.failure_code.as_deref() == Some("coordination.plan_invalid")
            && request.failure_message.as_deref()
                == Some("conflict: range correction and recheck round budget is exhausted"))
}

fn saved_findings_output(request: &TaskCoordinationRequest, execution: &db::Execution) -> bool {
    if execution.status != ExecutionStatus::Completed || execution.task_id != request.task_id {
        return false;
    }
    let Some(text) = execution
        .summary
        .as_deref()
        .filter(|text| text.len() <= 64 * 1024)
    else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    let subject_matches = match request.kind {
        TaskCoordinationRequestKind::ReviewFindings => {
            value.get("schema_version").and_then(Value::as_u64) == Some(3)
        }
        TaskCoordinationRequestKind::HumanDecisionResume => {
            value.get("schema_version").and_then(Value::as_u64) == Some(2)
                && value.get("human_decision_id").and_then(Value::as_str)
                    == request.source_subject_id.as_deref()
                && value.get("resumes_request_id").and_then(Value::as_str)
                    == request.resumes_request_id.as_deref()
                && value.get("range_review").is_some_and(Value::is_object)
        }
        _ => false,
    };
    subject_matches
        && value.get("request_id").and_then(Value::as_str) == Some(request.id.as_str())
        && value.get("task_id").and_then(Value::as_str) == Some(request.task_id.as_str())
        && value.get("authorization_version").and_then(Value::as_i64)
            == Some(request.authorization_version)
        && value
            .get("outputs")
            .is_none_or(|outputs| outputs.as_array().is_some_and(Vec::is_empty))
}

impl TaskCoordinationService {
    pub async fn saved_triage_recovery(
        &self,
        task_id: &str,
        request_id: &str,
        user_id: &str,
    ) -> Result<SavedTriageRecovery> {
        let (request, _) = self.get_request(task_id, request_id, user_id).await?;
        let task = TaskRepo::get_by_id(&*self.db, task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("Task", task_id.to_owned()))?;
        let limits =
            crate::task_autonomy::TaskAutonomyService::new(self.db.clone(), self.event_bus.clone())
                .get(task_id, user_id)
                .await?;
        let prior = sqlx::query(
            "SELECT failure_code,failure_message,execution_id,output_json FROM task_coordination_effect_retry
             WHERE request_id=? ORDER BY failed_request_version DESC LIMIT 1",
        ).bind(request_id).fetch_optional(self.db.pool()).await?;
        let execution = match request.execution_id.as_deref() {
            Some(id) => ExecutionRepo::get_by_id(&*self.db, id).await?,
            None => None,
        };
        let has_prior = prior.is_some();
        let valid_output = execution
            .as_ref()
            .is_some_and(|execution| saved_findings_output(&request, execution));
        let authorized: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task t JOIN project_member m ON m.project_id=t.project_id
             JOIN user u ON u.id=m.user_id WHERE t.id=? AND t.deleted_at IS NULL
             AND m.user_id=? AND m.role IN ('owner','admin'))",
        )
        .bind(task_id)
        .bind(user_id)
        .fetch_one(self.db.pool())
        .await?;
        let source_current: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_coordination_request q WHERE q.id=?
             AND NOT EXISTS(SELECT 1 FROM project_plan_batch_coordination_request b WHERE b.request_id=q.id)
             AND ((q.kind='review_findings' AND EXISTS (
                 SELECT 1 FROM task_review_coordination_source_current s
                 WHERE s.task_id=q.task_id AND s.report_id=q.review_report_artifact_id
                   AND s.report_digest=q.review_report_digest
                   AND s.producer_execution_id=q.review_producer_execution_id
                   AND s.authorization_version=q.authorization_version
             )) OR (q.kind='human_decision_resume' AND EXISTS (
                 SELECT 1 FROM review_range_correction_human_source_current s
                 WHERE s.request_id=q.resumes_request_id AND s.task_id=q.task_id
                   AND s.authorization_version=q.authorization_version
             ))))",
        ).bind(request_id).fetch_one(self.db.pool()).await?;
        let consumed: i64 = sqlx::query_scalar(
            "SELECT COALESCE((SELECT consumed FROM task_rework_consumption WHERE task_id=?),0)",
        )
        .bind(task_id)
        .fetch_one(self.db.pool())
        .await?;
        let applied = request.state == TaskCoordinationRequestState::Triaged && has_prior;
        let applying = request.state == TaskCoordinationRequestState::Running && has_prior;
        let eligible_kind = matches!(
            request.kind,
            TaskCoordinationRequestKind::ReviewFindings
                | TaskCoordinationRequestKind::HumanDecisionResume
        );
        let owner_failure = request.kind == TaskCoordinationRequestKind::HumanDecisionResume
            && request.failure_code.as_deref() == Some("review_correction_owner_active");
        let budget_policy_failure: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM review_human_budget_extension_retry_source WHERE request_id=?)",
        )
        .bind(request_id)
        .fetch_one(self.db.pool())
        .await?;
        let recoverable = eligible_kind
            && ((request.state == TaskCoordinationRequestState::Failed
                && (is_budget_failure(&request)
                    || owner_failure
                    || budget_policy_failure
                    || has_prior))
                || applying);
        let reason = if applied {
            "The saved coordinator decision was applied. Its earlier failure is preserved."
        } else if !recoverable || !valid_output {
            "This request has no eligible completed, saved range-triage output."
        } else if !authorized {
            "A current Project owner or administrator must authorize this recovery."
        } else if !source_current {
            "The exact review source or current Task authorization is no longer eligible. Resume or refresh the authorized flow first."
        } else if consumed >= limits.max_rework_rounds {
            "Authorize additional correction rounds before applying this saved decision."
        } else {
            "Apply the saved coordinator decision without another provider Start or coordinator turn."
        };
        Ok(SavedTriageRecovery {
            request_id: request.id,
            execution_id: request.execution_id,
            can_retry: recoverable
                && valid_output
                && authorized
                && source_current
                && consumed < limits.max_rework_rounds,
            applied,
            applying,
            reason: reason.to_owned(),
            task_version: task.version,
            request_version: request.version,
            limits_version: limits.version,
            previous_failure_code: prior
                .as_ref()
                .map(|row| row.try_get("failure_code"))
                .transpose()?,
            previous_failure_message: prior
                .as_ref()
                .map(|row| row.try_get("failure_message"))
                .transpose()?,
        })
    }

    /// Explicit Human effect retry. No provider work, turn refund, new Agent
    /// identity, rewritten response, or authorization version is manufactured.
    pub async fn retry_saved_triage(
        &self,
        task_id: &str,
        request_id: &str,
        user_id: &str,
        input: RetrySavedTriageRequest,
    ) -> Result<TaskCoordinationRequest> {
        if input.idempotency_key.trim().is_empty()
            || input.idempotency_key.len() > 256
            || input.reason.trim().is_empty()
            || input.reason.len() > 4096
        {
            return Err(invalid_plan("A bounded retry key and reason are required"));
        }
        let (original, _) = self.get_request(task_id, request_id, user_id).await?;
        let digest = sha256_hex(
            canonical_json(&json!({"user_id":user_id,"request_id":request_id,"input":&input}))?
                .as_bytes(),
        );
        let execution_id = original
            .execution_id
            .as_deref()
            .ok_or_else(|| invalid_plan("The failed request has no saved coordinator Execution"))?;
        let execution = ExecutionRepo::get_by_id(&*self.db, execution_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("Execution", execution_id.to_owned()))?;
        if !saved_findings_output(&original, &execution) {
            return Err(output_not_permitted(
                "The saved response is not a completed exact range-triage or Human-resume decision",
            ));
        }
        let output = execution.summary.as_deref().unwrap_or_default();
        let now = now_rfc3339();
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let authorized: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task t JOIN project_member m ON m.project_id=t.project_id
             JOIN user u ON u.id=m.user_id WHERE t.id=? AND t.deleted_at IS NULL
             AND m.user_id=? AND m.role IN ('owner','admin'))",
        )
        .bind(task_id)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        if !authorized {
            return Err(coordination_error(
                "coordination.not_authorized",
                "Only a current Project owner or administrator may retry saved effects",
            ));
        }
        let replay = sqlx::query("SELECT request_digest,request_id FROM task_coordination_effect_retry WHERE task_id=? AND idempotency_key=?")
            .bind(task_id).bind(&input.idempotency_key).fetch_optional(&mut *tx).await?;
        if let Some(row) = replay {
            if row.try_get::<String, _>("request_digest")? != digest
                || row.try_get::<String, _>("request_id")? != request_id
            {
                return Err(db::DbError::IdempotencyConflict.into());
            }
        } else {
            if original.version != input.expected_request_version {
                return Err(db::DbError::VersionConflict.into());
            }
            let inserted = sqlx::query(
                "INSERT INTO task_coordination_effect_retry(task_id,request_id,failed_request_version,
                 restored_request_version,task_version,authorization_version,limits_version,execution_id,
                 output_json,output_digest,failure_code,failure_message,failed_at,requested_by,reason,
                 idempotency_key,request_digest,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            ).bind(task_id).bind(request_id).bind(original.version).bind(original.version+1)
                .bind(input.expected_task_version).bind(original.authorization_version).bind(input.expected_limits_version)
                .bind(execution_id).bind(output).bind(sha256_hex(output.as_bytes()))
                .bind(original.failure_code.as_deref().unwrap_or_default())
                .bind(original.failure_message.as_deref().unwrap_or_default()).bind(&original.updated_at)
                .bind(user_id).bind(&input.reason).bind(&input.idempotency_key).bind(&digest).bind(&now)
                .execute(&mut *tx).await;
            if let Err(error) = inserted {
                if error
                    .as_database_error()
                    .is_some_and(|error| error.message() == "FORGE_COORDINATION_EFFECT_RETRY_STALE")
                {
                    return Err(coordination_error("coordination.effect_retry_stale", "The exact saved output, Task authority, limits or request changed. Refresh the recovery state."));
                }
                return Err(error.into());
            }
            let changed = sqlx::query(
                "UPDATE task_coordination_request SET state='running',version=version+1,
                 failure_code=NULL,failure_message=NULL,completed_at=NULL,updated_at=?
                 WHERE id=? AND version=? AND state='failed'",
            )
            .bind(&now)
            .bind(request_id)
            .bind(original.version)
            .execute(&mut *tx)
            .await?;
            if changed.rows_affected() != 1 {
                return Err(db::DbError::VersionConflict.into());
            }
            let event = self.event("task.coordination_effect_retry_requested", "task_coordination_request", request_id,
                "human", Some(user_id), task_id,
                json!({"task_id":task_id,"request_id":request_id,"execution_id":execution_id,
                    "failed_request_version":original.version,"limits_version":input.expected_limits_version}), &now);
            DomainEventRepo::append_event_in_tx(&*self.db, &mut tx, &event).await?;
        }
        tx.commit().await?;
        let current = TaskCoordinationRepo::get_task_coordination_request(&*self.db, request_id)
            .await?
            .ok_or_else(|| {
                ServiceError::not_found("coordination request", request_id.to_owned())
            })?;
        if current.state == TaskCoordinationRequestState::Triaged {
            return Ok(current);
        }
        if current.state != TaskCoordinationRequestState::Running {
            return Err(coordination_error(
                "coordination.effect_retry_stale",
                "This retry already ended; inspect its current state before a new recovery",
            ));
        }
        let result = if current.kind == TaskCoordinationRequestKind::HumanDecisionResume {
            self.complete_turn(&current, &execution).await
        } else {
            self.complete_range_review_findings_turn(&current, &execution, None)
                .await
        };
        if let Err(error) = result {
            let code = match &error {
                ServiceError::Coordination { code, .. } => *code,
                _ => "coordination.effect_retry_failed",
            };
            self.mark_request_failed(&current, code, &error.to_string())
                .await?;
            return Err(error);
        }
        TaskCoordinationRepo::get_task_coordination_request(&*self.db, request_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("coordination request", request_id.to_owned()))
    }
}
