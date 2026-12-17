use db::{AgentRepo, DbError, ExecutionRepo, ExecutionStatus, ResumePolicy, StopReason};

use crate::{Result, ServiceError};

use super::TaskDispatcher;

impl TaskDispatcher {
    /// Recover confirmed OpenCode transport resets only after the failure
    /// policy has durably granted rework. Admission rechecks the full view
    /// under the SQLite writer lock before clearing the exact lifecycle block.
    pub(super) async fn resume_interrupted_workers(&self) -> Result<u64> {
        let sources: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT execution_id, agent_id, authorization_version FROM worker_transport_recovery
             WHERE retry_at <= datetime('now') ORDER BY retry_at, execution_id LIMIT 32",
        )
        .fetch_all(self.db.pool())
        .await?;
        let mut started = 0;
        for (parent, agent_id, version) in sources {
            if self.is_stopped() {
                break;
            }
            let Some(agent) = AgentRepo::get_by_id(&*self.db, &agent_id).await? else {
                continue;
            };
            if !crate::agent_capacity::has_running_execution_capacity(&self.db, &agent).await? {
                continue;
            }
            let result = async {
                let launch = self.task_service.follow_up_execution(
                    parent.clone(),
                    "The OpenCode connection was interrupted. Resume the same authorized work in this session. Inspect retained changes and receipts first. Preserve existing results. Do not repeat external operations or change scope, permissions or review criteria.".to_owned(),
                    Some(agent_id),
                    None,
                    format!("transport-resume:{version}:{parent}"),
                ).await?;
                if launch.idempotent_replay {
                    return Ok::<bool, ServiceError>(false);
                }
                self.task_service.start_execution(launch.execution.id).await.map(|start| start.accepted)
            }.await;
            match result {
                Ok(true) => started += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(parent, %error, "exact worker transport recovery deferred")
                }
            }
        }
        Ok(started)
    }

    /// Finish admitted Agent WorkUnit Starts that were durably committed but
    /// have not yet crossed the provider boundary. The provider attempt
    /// receipt fences concurrent ticks and uncertain responses.
    pub(super) async fn recover_pending_provider_starts(&self) -> Result<u64> {
        let executions = ExecutionRepo::list_pending_provider_starts(&*self.db).await?;
        #[cfg(test)]
        if let Some(barrier) = self.after_pending_snapshot_barrier.as_ref() {
            barrier.wait().await;
        }
        let mut started = 0;
        for execution in executions {
            if self.is_stopped() {
                break;
            }
            let dispatch_state: Option<String> =
                sqlx::query_scalar("SELECT state FROM task_dispatch WHERE task_id = ?")
                    .bind(&execution.task_id)
                    .fetch_optional(self.db.pool())
                    .await?;
            if matches!(dispatch_state.as_deref(), Some("paused" | "cancelled")) {
                tracing::debug!(
                    task_id = %execution.task_id,
                    execution_id = %execution.id,
                    state = ?dispatch_state,
                    "pending provider Start remains blocked by Task dispatch intent"
                );
                continue;
            }
            let Some(agent_id) = execution.agent_id.as_deref() else {
                continue;
            };
            let Some(_agent) = AgentRepo::get_by_id(&*self.db, agent_id).await? else {
                continue;
            };
            match self
                .task_service
                .start_execution(execution.id.clone())
                .await
            {
                Ok(result) if result.accepted => started += 1,
                Ok(_) => {}
                Err(ServiceError::AgentPaused { .. }) => {
                    tracing::debug!(
                        task_id = %execution.task_id,
                        execution_id = %execution.id,
                        "Agent paused before provider Start was claimed"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        task_id = %execution.task_id,
                        execution_id = %execution.id,
                        %error,
                        "pending provider Start could not be dispatched"
                    );
                }
            }
        }
        Ok(started)
    }

    /// Resume only exact WorkUnit-bound Executions explicitly marked for
    /// automatic recovery. Candidate discovery is by Execution identity and
    /// never depends on Task status or latest-per-Task selection.
    pub(super) async fn recover_auto_cancelled_work_unit_executions(&self) -> Result<u64> {
        let candidates = ExecutionRepo::list_work_unit_auto_recovery_candidates(&*self.db).await?;
        let mut resumed = 0;
        for execution in candidates {
            if self.is_stopped() {
                break;
            }
            let dispatch_state: Option<String> =
                sqlx::query_scalar("SELECT state FROM task_dispatch WHERE task_id = ?")
                    .bind(&execution.task_id)
                    .fetch_optional(self.db.pool())
                    .await?;
            if matches!(dispatch_state.as_deref(), Some("paused" | "cancelled")) {
                continue;
            }
            if !is_exact_auto_recovery_candidate(&execution) {
                continue;
            }
            let Some(agent_id) = execution.agent_id.as_deref() else {
                continue;
            };
            let Some(agent) = AgentRepo::get_by_id(&*self.db, agent_id).await? else {
                continue;
            };
            if agent.paused {
                tracing::debug!(
                    task_id = %execution.task_id,
                    execution_id = %execution.id,
                    agent_id = %agent_id,
                    "Auto recovery remains pending while its Agent is paused"
                );
                continue;
            }
            if !crate::task_service::execution::has_exact_work_unit_target(
                &self.db,
                &execution.task_id,
                &execution,
            )
            .await?
                || crate::task_service::resumable_external_session(
                    &self.db,
                    &execution,
                    execution.agent_id.as_deref(),
                    execution.workspace_id.as_deref(),
                )
                .await?
                .is_none()
            {
                tracing::debug!(
                    task_id = %execution.task_id,
                    execution_id = %execution.id,
                    "Auto recovery awaits an exact reusable HarnessSession or Human decision"
                );
                continue;
            }

            let result = async {
                let launch = self
                    .task_service
                    .re_execute_automatic_recovery_execution(execution.id.clone())
                    .await?;
                if launch.idempotent_replay {
                    Ok(false)
                } else {
                    #[cfg(test)]
                    if let Some(barrier) = self.after_auto_admission_barrier.as_ref() {
                        barrier.wait().await;
                        barrier.wait().await;
                    }
                    self.task_service
                        .start_execution(launch.execution.id.clone())
                        .await
                        .map(|start| start.accepted)
                }
            }
            .await;
            match result {
                Ok(true) => resumed += 1,
                Ok(false) => {}
                Err(ServiceError::Db(DbError::VersionConflict))
                | Err(ServiceError::Db(DbError::TaskVersionConflict { .. })) => {
                    tracing::debug!(
                        task_id = %execution.task_id,
                        execution_id = %execution.id,
                        "automatic execution recovery lost a version race"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        task_id = %execution.task_id,
                        execution_id = %execution.id,
                        %error,
                        "automatic execution recovery failed"
                    );
                }
            }
        }
        Ok(resumed)
    }
}

fn is_exact_auto_recovery_candidate(execution: &db::Execution) -> bool {
    execution.work_unit_id.is_some()
        && execution.status == ExecutionStatus::Cancelled
        && execution.resume_policy == Some(ResumePolicy::Auto)
        && matches!(
            execution.stop_reason,
            Some(StopReason::CrashRecovery | StopReason::GracefulShutdown)
        )
}

#[cfg(test)]
mod tests {
    use super::is_exact_auto_recovery_candidate;
    use db::{ExecutionStatus, ResumePolicy, StopReason};

    #[test]
    fn automatic_recovery_requires_exact_work_unit_execution_and_authorized_stop_reason() {
        let mut execution = db::Execution {
            id: "execution".to_owned(),
            task_id: "task".to_owned(),
            agent_id: Some("agent".to_owned()),
            actor_kind: None,
            actor_id: None,
            role: "implementer".to_owned(),
            status: ExecutionStatus::Cancelled,
            stop_reason: Some(StopReason::CrashRecovery),
            stopped_by: Some("system:recovery".to_owned()),
            resume_policy: Some(ResumePolicy::Auto),
            stopped_at: Some("2026-01-01T00:00:00Z".to_owned()),
            parent_execution_id: None,
            harness_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            prompt: None,
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: None,
            workspace_id: None,
            work_unit_id: Some("work-unit".to_owned()),
            work_unit_version: Some(1),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        assert!(is_exact_auto_recovery_candidate(&execution));

        execution.stop_reason = Some(StopReason::ExecutorFailed);
        assert!(!is_exact_auto_recovery_candidate(&execution));
        execution.stop_reason = Some(StopReason::CrashRecovery);
        execution.status = ExecutionStatus::Failed;
        assert!(!is_exact_auto_recovery_candidate(&execution));
        execution.status = ExecutionStatus::Cancelled;
        execution.work_unit_id = None;
        assert!(!is_exact_auto_recovery_candidate(&execution));
    }
}
