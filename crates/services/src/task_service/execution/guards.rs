use super::*;

impl TaskService {
    pub(super) async fn wait_for_agent_active_before_dispatch(
        &self,
        execution: &Execution,
    ) -> Result<Option<db::Execution>> {
        let Some(agent_id) = execution.agent_id.as_deref() else {
            return Ok(None);
        };
        let deadline = tokio::time::Instant::now() + DISPATCH_STATUS_WAIT_CEILING;

        loop {
            let current_execution = ExecutionRepo::get_by_id(&*self.db, &execution.id)
                .await?
                .ok_or_else(|| ServiceError::not_found("execution", execution.id.clone()))?;
            if current_execution.status != ExecutionStatus::Running {
                tracing::info!(
                    execution_id = %execution.id,
                    status = %current_execution.status,
                    "execution dispatch stopped while waiting for agent"
                );
                return Ok(Some(current_execution));
            }

            let agent = AgentRepo::get_by_id(&*self.db, agent_id)
                .await?
                .ok_or_else(|| ServiceError::not_found("agent", agent_id.to_owned()))?;
            let status = compute_effective_status(&self.db, &agent).await?;
            if status == EffectiveStatus::Active
                || self
                    .busy_only_because_current_execution(&status, &agent, execution)
                    .await?
            {
                return Ok(None);
            }

            if tokio::time::Instant::now() >= deadline {
                let message = format!(
                    "agent {agent_id} did not become active within 600s before dispatch; last effective_status={status}"
                );
                return self
                    .fail_execution_before_dispatch(&execution.id, message)
                    .await
                    .map(Some);
            }

            tracing::debug!(
                execution_id = %execution.id,
                %agent_id,
                effective_status = %status,
                "waiting to dispatch execution"
            );
            // V1 keeps the wait inside the existing execution task instead of adding
            // a scheduler queue; queued work remains Running and resumes on recovery.
            tokio::time::sleep(DISPATCH_STATUS_POLL_INTERVAL).await;
        }
    }

    pub(super) async fn busy_only_because_current_execution(
        &self,
        status: &EffectiveStatus,
        agent: &Agent,
        execution: &Execution,
    ) -> Result<bool> {
        if *status != EffectiveStatus::Busy {
            return Ok(false);
        }
        let running_count = count_running_executions(&self.db, &agent.id).await?;
        if running_count <= agent.max_concurrent_tasks {
            return Ok(true);
        }
        let task = TaskRepo::get_by_id(&*self.db, &execution.task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", execution.task_id.clone()))?;
        let canonical_role =
            db::canonical_task_role_name(&execution.role).unwrap_or_else(|| execution.role.clone());
        let role_authorized =
            match current_role_memberships_authoritative(&self.db, &task.id, &canonical_role)
                .await?
            {
                Some(memberships) => memberships.iter().any(|membership| {
                    membership.status == db::RoleMembershipStatus::Active
                        && membership.actor_kind == db::ActorKind::Agent
                        && membership.actor_id == agent.id
                }),
                // Non-TaskRole execution labels have no assignment authority.
                // The exact Execution identity is the only remaining target
                // for this capacity exception.
                None => execution.agent_id.as_deref() == Some(agent.id.as_str()),
            };
        if !role_authorized {
            return Ok(false);
        }
        Ok(running_count <= agent.max_concurrent_tasks)
    }

    pub async fn fail_execution_before_dispatch(
        &self,
        execution_id: &str,
        error: String,
    ) -> Result<db::Execution> {
        self.finish_dispatch_failure(execution_id, error, false)
            .await
    }

    pub(super) async fn fail_prepared_start(
        &self,
        execution_id: &str,
        error: &ServiceError,
    ) -> Result<db::Execution> {
        let plan_denied = matches!(
            error,
            ServiceError::Db(
                db::DbError::ProjectPlanBatchInactive
                    | db::DbError::ProjectDependencyUnsatisfied
                    | db::DbError::ProjectPlanApplyIncomplete
            )
        );
        self.finish_dispatch_failure(execution_id, error.to_string(), plan_denied)
            .await
    }

    async fn finish_dispatch_failure(
        &self,
        execution_id: &str,
        error: String,
        plan_denied: bool,
    ) -> Result<db::Execution> {
        let current = ExecutionRepo::get_by_id(&*self.db, execution_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("execution", execution_id.to_owned()))?;
        let failed_at = now_rfc3339();
        let mut event = super::super::execution_status_domain_event(
            &current,
            &ExecutionStatus::Failed,
            &failed_at,
        );
        if plan_denied {
            let mut payload: Value = serde_json::from_str(&event.payload_json)
                .map_err(|error| ServiceError::invalid_operation(error.to_string()))?;
            payload["project_plan_start_denied"] = json!(true);
            event.payload_json = payload.to_string();
        }
        let update = db::UpdateExecution {
            id: execution_id.to_owned(),
            status: Some(ExecutionStatus::Failed),
            stop_reason: Some(Some(db::StopReason::ExecutorFailed)),
            stopped_by: Some(Some(
                api_types::Actor::system(api_types::SystemComponent::Dispatch).display(),
            )),
            resume_policy: Some(Some(db::ResumePolicy::Manual)),
            stopped_at: Some(Some(failed_at.clone())),
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: Some(Some(error)),
            executor_config_snapshot_json: None,
            updated_at: failed_at,
        };
        let (execution, committed_event) = match ExecutionRepo::fail_pending_provider_start(
            &*self.db,
            execution_id,
            update.clone(),
            event.clone(),
        )
        .await?
        {
            db::PendingProviderStartFailure::Resolved(execution, event) => (*execution, event),
            db::PendingProviderStartFailure::Attempted(execution)
            | db::PendingProviderStartFailure::NotRunning(execution) => return Ok(execution),
            db::PendingProviderStartFailure::NotPending(execution) => {
                if execution.status != ExecutionStatus::Running {
                    return Ok(execution);
                }
                ExecutionRepo::update_with_event(&*self.db, update, event)
                    .await
                    .map_err(ServiceError::from)?
            }
        };
        self.publish_committed_domain_event(&committed_event);
        self.revoke_active_workspace_lease_for_execution(&execution.task_id, &execution.id)
            .await;
        super::publish_terminal_execution_event(self, &execution);
        if plan_denied && execution.work_unit_id.is_some() {
            crate::task_lifecycle::TaskLifecycleService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            )
            .block(
                &execution.task_id,
                crate::task_lifecycle::LifecycleCause::Execution(execution.id.clone()),
                "project_plan_start_denied",
                execution.id.clone(),
                format!("project-plan-start-denied:{}", execution.id),
            )
            .await?;
        } else if should_block_task_for_failed_execution(&execution) {
            if let Err(error) = self.annotate_dispatch_failure_block(&execution).await {
                tracing::warn!(
                    execution_id = %execution.id,
                    task_id = %execution.task_id,
                    %error,
                    "failed to block task after dispatch failure"
                );
            }
        }
        Ok(execution)
    }

    /// Terminalize an Execution only after this process's embedded dispatch
    /// task returned an error. The embedded provider owns the entire local run,
    /// so its return proves no provider attempt is still live on this host.
    /// An attempted-only or uncertain Start never reaches this path: the
    /// database write requires the exact accepted receipt, and the Execution
    /// must be routed to this host's embedded daemon.
    pub(crate) async fn fail_embedded_execution_after_dispatch(
        &self,
        execution_id: &str,
        error: String,
    ) -> Result<db::Execution> {
        let current = ExecutionRepo::get_by_id(&*self.db, execution_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("execution", execution_id.to_owned()))?;
        if current.status != ExecutionStatus::Running {
            return Ok(current);
        }
        let daemon_id =
            crate::daemon_transport::router::resolved_daemon_id_for_execution(&current)?;
        let daemon = db::DaemonRepo::get_by_id(&*self.db, &daemon_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("daemon", daemon_id.clone()))?;
        if !crate::embedded_daemon::is_embedded_daemon_machine(&daemon.machine_id) {
            return Err(ServiceError::invalid_operation(
                "embedded dispatch failure cannot terminalize an Execution owned by another daemon",
            ));
        }

        let failed_at = now_rfc3339();
        let event = super::super::execution_status_domain_event(
            &current,
            &ExecutionStatus::Failed,
            &failed_at,
        );
        let update = db::UpdateExecution {
            id: execution_id.to_owned(),
            status: Some(ExecutionStatus::Failed),
            stop_reason: Some(Some(db::StopReason::ExecutorFailed)),
            stopped_by: Some(Some(
                api_types::Actor::system(api_types::SystemComponent::Dispatch).display(),
            )),
            resume_policy: Some(Some(db::ResumePolicy::Manual)),
            stopped_at: Some(Some(failed_at.clone())),
            external_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: Some(Some(error)),
            executor_config_snapshot_json: None,
            updated_at: failed_at,
        };
        let (execution, committed_event) =
            match ExecutionRepo::fail_local_provider_start_after_dispatch(
                &*self.db,
                execution_id,
                update,
                event,
            )
            .await?
            {
                db::LocalProviderStartFailure::Failed(execution, event) => (*execution, event),
                db::LocalProviderStartFailure::NotAccepted(execution)
                | db::LocalProviderStartFailure::NotRunning(execution) => {
                    tracing::warn!(
                        execution_id,
                        status = %execution.status,
                        "embedded dispatch failure did not match an accepted local provider Start; preserving the Execution"
                    );
                    return Ok(execution);
                }
            };
        self.publish_committed_domain_event(&committed_event);
        self.revoke_active_workspace_lease_for_execution(&execution.task_id, &execution.id)
            .await;
        super::publish_terminal_execution_event(self, &execution);
        if should_block_task_for_failed_execution(&execution) {
            if let Err(error) = self.annotate_dispatch_failure_block(&execution).await {
                tracing::warn!(
                    execution_id = %execution.id,
                    task_id = %execution.task_id,
                    %error,
                    "failed to block task after embedded dispatch failure"
                );
            }
        }
        Ok(execution)
    }
}
