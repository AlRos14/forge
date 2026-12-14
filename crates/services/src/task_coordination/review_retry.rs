//! Recovery of pre-start context failures and bounded schema repairs.
//! A turn that reached execution can only be retried through the repair ledger.
use super::*;
use db::{
    ReviewFindingsRetryBinding, REVIEW_FINDINGS_SCHEMA3_PROMPT_FAILURE_CODE,
    REVIEW_FINDINGS_SCHEMA3_PROMPT_FAILURE_MESSAGES,
};

fn is_known_range_schema3_failure(request: &db::TaskCoordinationRequest) -> bool {
    request.failure_code.as_deref() == Some(REVIEW_FINDINGS_SCHEMA3_PROMPT_FAILURE_CODE)
        && request.failure_message.as_deref().is_some_and(|message| {
            REVIEW_FINDINGS_SCHEMA3_PROMPT_FAILURE_MESSAGES.contains(&message)
        })
}

impl TaskCoordinationService {
    /// The old 64 KiB input check could strand a charged request before
    /// reserving any Execution. Reuse its original wake only while the exact
    /// report and grant are current. The new limit has a distinct error.
    pub(super) async fn recover_unstarted_range_contexts(&self, limit: i64) -> Result<usize> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT w.id FROM task_coordination_request r
             JOIN orchestrator_wake w ON w.id=r.wake_id AND w.task_id=r.task_id
             WHERE r.kind='review_findings' AND r.state='requested'
               AND r.execution_id IS NULL AND w.state='failed' AND w.attempt_count=0
               AND w.current_attempt IS NULL AND w.last_error=?
               AND NOT EXISTS (SELECT 1 FROM orchestrator_wake_execution e WHERE e.wake_id=w.id)
               AND NOT EXISTS (SELECT 1 FROM project_plan_batch_coordination_request b WHERE b.request_id=r.id)
               AND EXISTS (
                 SELECT 1 FROM task_review_coordination_source_current s
                 JOIN task_coordination c ON c.task_id=s.task_id
                 WHERE s.task_id=r.task_id AND s.report_id=r.review_report_artifact_id
                   AND s.report_digest=r.review_report_digest
                   AND s.producer_execution_id=r.review_producer_execution_id
                   AND s.authorization_version=r.authorization_version
                   AND c.coordinator_task_role_id=w.task_role_id
                   AND c.coordinator_actor_id=w.actor_id AND c.coordinator_actor_kind=w.actor_kind
               )
             ORDER BY r.created_at,r.id LIMIT ?",
        )
        .bind("orchestrator context load failed: invalid operation: range ReviewFindings context exceeds 64 KiB")
        .bind(limit.clamp(1, 100))
        .fetch_all(self.db.pool())
        .await?;
        let mut recovered = 0;
        for id in ids {
            let now = now_rfc3339();
            if db::OrchestratorWakeRepo::transition_orchestrator_wake(
                &*self.db,
                db::TransitionOrchestratorWake {
                    id,
                    expected_state: Some(db::OrchestratorWakeState::Failed),
                    lease_owner: None,
                    state: db::OrchestratorWakeState::Pending,
                    available_at: Some(now.clone()),
                    current_attempt: None,
                    last_error: None,
                    updated_at: now,
                },
            )
            .await?
            {
                recovered += 1;
            }
        }
        Ok(recovered)
    }

    /// Reconcile at most `limit` known failed range ReviewFindings requests.
    /// The ledger makes this idempotent and bounded to one successor per source.
    pub(crate) async fn process_failed_range_review_findings_retries(
        &self,
        limit: i64,
    ) -> Result<usize> {
        let rows = sqlx::query(
            "SELECT failed.id,failed.task_id
             FROM task_coordination_request failed
             WHERE failed.kind='review_findings' AND failed.state='failed'
               AND failed.failure_code=?
               AND failed.failure_message IN (?,?)
               AND NOT EXISTS(
                   SELECT 1 FROM task_coordination_request_retry retry
                   WHERE retry.failed_request_id=failed.id
                      OR (retry.task_id=failed.task_id
                          AND retry.authorization_version=failed.authorization_version
                          AND retry.review_report_artifact_id=failed.review_report_artifact_id)
               )
               AND NOT EXISTS(
                   SELECT 1 FROM project_plan_batch_coordination_request scope
                   WHERE scope.request_id=failed.id
               )
               AND NOT EXISTS(
                   SELECT 1 FROM task_coordination_request active
                   WHERE active.task_id=failed.task_id
                     AND active.authorization_version=failed.authorization_version
                     AND active.review_report_artifact_id=failed.review_report_artifact_id
                     AND active.kind='review_findings'
                     AND active.state NOT IN ('failed','cancelled')
               )
             ORDER BY failed.created_at,failed.id LIMIT ?",
        )
        .bind(REVIEW_FINDINGS_SCHEMA3_PROMPT_FAILURE_CODE)
        .bind(REVIEW_FINDINGS_SCHEMA3_PROMPT_FAILURE_MESSAGES[0])
        .bind(REVIEW_FINDINGS_SCHEMA3_PROMPT_FAILURE_MESSAGES[1])
        .bind(limit.clamp(1, 100))
        .fetch_all(self.db.pool())
        .await?;

        let mut retried = 0;
        for row in rows {
            let failed_request_id: String = row.try_get("id")?;
            let task_id: String = row.try_get("task_id")?;
            match self
                .retry_failed_range_review_findings_request(&task_id, &failed_request_id)
                .await
            {
                Ok(Some((_, true))) => retried += 1,
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(
                        task_id,
                        failed_request_id,
                        %error,
                        "range ReviewFindings retry remains pending after a source-local error"
                    );
                }
            }
        }
        Ok(retried)
    }

    /// Create or replay the single exact successor for one failed range
    /// ReviewFindings request. Returns `None` when the source is no longer
    /// eligible, including paused, manual, stale, revoked, superseded, triaged
    /// or batch-bound cases.
    pub(crate) async fn retry_failed_range_review_findings_request(
        &self,
        task_id: &str,
        failed_request_id: &str,
    ) -> Result<Option<(TaskCoordinationRequest, bool)>> {
        let Some(failed) =
            TaskCoordinationRepo::get_task_coordination_request(&*self.db, failed_request_id)
                .await?
        else {
            return Ok(None);
        };
        if failed.task_id != task_id
            || failed.state != TaskCoordinationRequestState::Failed
            || failed.kind != TaskCoordinationRequestKind::ReviewFindings
            || !is_known_range_schema3_failure(&failed)
        {
            return Ok(None);
        }
        let Some(report_id) = failed.review_report_artifact_id.as_deref() else {
            return Ok(None);
        };
        let Some(report_digest) = failed.review_report_digest.as_deref() else {
            return Ok(None);
        };
        let Some(producer_execution_id) = failed.review_producer_execution_id.as_deref() else {
            return Ok(None);
        };

        if let Some(existing) =
            TaskCoordinationRepo::get_review_findings_retry_by_failed_request(&*self.db, &failed.id)
                .await?
        {
            return Ok(Some((existing, false)));
        }
        if let Some(existing) = TaskCoordinationRepo::get_review_findings_retry_by_source(
            &*self.db,
            task_id,
            failed.authorization_version,
            report_id,
        )
        .await?
        {
            return Ok(Some((existing, false)));
        }

        // A Project batch origin has additional binding authority. This repair
        // intentionally does not mint an unbound successor; it skips the batch
        // with an explicit note and leaves the failed request as history.
        let batch_bound: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM project_plan_batch_coordination_request
                           WHERE request_id=?)",
        )
        .bind(&failed.id)
        .fetch_one(self.db.pool())
        .await?;
        if batch_bound {
            tracing::info!(
                task_id,
                failed_request_id = %failed.id,
                "range ReviewFindings retry skipped: failed request has a Project batch origin"
            );
            return Ok(None);
        }
        if TaskCoordinationRepo::has_current_project_plan_batch_coordination_authorization(
            &*self.db, task_id,
        )
        .await?
        {
            tracing::info!(
                task_id,
                failed_request_id = %failed.id,
                "range ReviewFindings retry skipped: current coordination is Project-batch scoped"
            );
            return Ok(None);
        }

        // Exact persisted range report, exact report revision, request_changes.
        let range_ok: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM review_range_report report
                JOIN artifact artifact
                  ON artifact.id=report.report_artifact_id
                 AND artifact.task_id=report.task_id
                WHERE report.report_artifact_id=? AND report.task_id=?
                  AND report.report_digest=? AND report.execution_id=?
                  AND report.verdict='request_changes'
                  AND artifact.kind='review_report'
                  AND artifact.digest=report.report_digest
            )",
        )
        .bind(report_id)
        .bind(task_id)
        .bind(report_digest)
        .bind(producer_execution_id)
        .fetch_one(self.db.pool())
        .await?;
        if !range_ok {
            return Ok(None);
        }

        let already_triaged_or_corrected: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_review_triage WHERE review_report_artifact_id=?)
                OR EXISTS(SELECT 1 FROM review_rework_round WHERE report_artifact_id=?)",
        )
        .bind(report_id)
        .bind(report_id)
        .fetch_one(self.db.pool())
        .await?;
        if already_triaged_or_corrected {
            return Ok(None);
        }

        let source_current: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM task_review_coordination_source_current source
                WHERE source.report_id=? AND source.task_id=?
                  AND source.report_digest=? AND source.producer_execution_id=?
                  AND source.authorization_version=?
            )",
        )
        .bind(report_id)
        .bind(task_id)
        .bind(report_digest)
        .bind(producer_execution_id)
        .bind(failed.authorization_version)
        .fetch_one(self.db.pool())
        .await?;
        if !source_current {
            return Ok(None);
        }

        let current_authority: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM task_coordination coordination
                JOIN task task ON task.id=coordination.task_id AND task.deleted_at IS NULL
                JOIN task_dispatch dispatch ON dispatch.task_id=coordination.task_id
                JOIN task_lifecycle lifecycle ON lifecycle.task_id=coordination.task_id
                JOIN task_coordination_request failed
                  ON failed.id=? AND failed.task_id=coordination.task_id
                WHERE coordination.task_id=? AND coordination.authorization_version=?
                  AND coordination.mode=failed.mode
                  AND coordination.revoked_at IS NULL AND coordination.team_stale=0
                  AND coordination.coordinator_task_role_id IS NOT NULL
                  AND coordination.coordinator_actor_kind='agent'
                  AND coordination.coordinator_actor_id IS NOT NULL
                  AND coordination.team_digest=
                      json_extract(json_extract(failed.brief_json,'$.context'),'$.team_digest')
                  AND coordination.envelope_digest=
                      json_extract(json_extract(failed.brief_json,'$.context'),'$.envelope_digest')
                  AND dispatch.state='running'
                  AND lifecycle.state NOT IN ('done','cancelled','merging')
            )",
        )
        .bind(&failed.id)
        .bind(task_id)
        .bind(failed.authorization_version)
        .fetch_one(self.db.pool())
        .await?;
        if !current_authority {
            return Ok(None);
        }

        self.request_review_findings_for_report_inner(
            task_id,
            report_id,
            Some(ReviewFindingsRetryBinding {
                failed_request_id: failed.id,
                expected_failed_version: failed.version,
            }),
        )
        .await
    }
}
