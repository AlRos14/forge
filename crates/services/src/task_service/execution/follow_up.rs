use super::*;

impl TaskService {
    /// Renew one exact due typed executor-availability deadline through the
    /// dedicated idempotent continuation path. The origin must still be the
    /// newest attempt for this exact open WorkUnit, and the current assignment
    /// must still be the same pending Actor.
    pub(crate) async fn retry_executor_unavailable_same_agent(
        &self,
        origin_execution_id: &str,
        work_unit: &db::WorkUnit,
    ) -> Result<Option<Execution>> {
        let Some(origin) = ExecutionRepo::get_by_id(&*self.db, origin_execution_id).await? else {
            return Ok(None);
        };
        if origin.status != ExecutionStatus::Failed
            || origin.task_id != work_unit.task_id
            || origin.work_unit_id.as_deref() != Some(work_unit.id.as_str())
            || origin.work_unit_version != Some(work_unit.version)
            || origin.role != work_unit.role
        {
            return Ok(None);
        }
        if !crate::executor_availability::execution_is_latest_for_work_unit(
            &self.db,
            origin_execution_id,
            &work_unit.id,
        )
        .await?
        {
            return Ok(None);
        }
        if crate::executor_availability::execution_has_uncertain_provider_start(
            &self.db,
            origin_execution_id,
        )
        .await?
        {
            return Ok(None);
        }
        match crate::executor_availability::executor_availability_hint(&origin) {
            crate::executor_availability::ExecutorAvailabilityHint::RetryAt(retry_at)
                if retry_at <= chrono::Utc::now() => {}
            _ => return Ok(None),
        }
        let Some(db::ActorRef::Agent(agent_id)) = work_unit.assigned_actor.as_ref() else {
            return Ok(None);
        };
        if origin.actor_ref() != Some(db::ActorRef::Agent(agent_id.clone())) {
            return Ok(None);
        }
        if let Some(coordination) =
            db::TaskCoordinationRepo::get_task_coordination(&*self.db, &work_unit.task_id).await?
        {
            if coordination.revoked_at.is_some() || coordination.team_stale {
                return Ok(None);
            }
        }
        let Some(agent) = AgentRepo::get_by_id(&*self.db, agent_id).await? else {
            return Ok(None);
        };
        if agent.paused {
            return Ok(None);
        }
        let result = self
            .follow_up_executor_unavailable(
                origin.id.clone(),
                crate::executor_availability::same_agent_retry_prompt(work_unit),
                agent_id.clone(),
                crate::executor_availability::same_agent_retry_idempotency_key(&origin.id),
            )
            .await?;
        if !result.idempotent_replay {
            self.start_execution(result.execution.id.clone()).await?;
            self.publish(ForgeEvent {
                event_type: "follow_up.dispatched".to_owned(),
                entity_id: work_unit.task_id.clone(),
                timestamp: event_timestamp(),
                context: EventContext::FollowUpDispatched {
                    task_id: work_unit.task_id.clone(),
                    parent_execution_id: origin.id.clone(),
                    execution_id: result.execution.id.clone(),
                    trigger: "executor_unavailable_retry_at".to_owned(),
                },
            });
        }
        ExecutionRepo::get_by_id(&*self.db, &result.execution.id)
            .await?
            .ok_or_else(|| ServiceError::not_found("execution", result.execution.id))
            .map(Some)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_role_follow_up(
        &self,
        task_id: &str,
        role: &str,
        parent_execution_id: String,
        prompt: String,
        trigger: &str,
        idempotency_key: String,
    ) -> Result<Execution> {
        self.dispatch_role_follow_up_exact(
            task_id,
            role,
            parent_execution_id,
            None,
            prompt,
            trigger,
            idempotency_key,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_role_follow_up_with_agent(
        &self,
        task_id: &str,
        role: &str,
        parent_execution_id: String,
        agent_id: String,
        prompt: String,
        trigger: &str,
        idempotency_key: String,
    ) -> Result<Execution> {
        self.dispatch_role_follow_up_exact(
            task_id,
            role,
            parent_execution_id,
            Some(agent_id),
            prompt,
            trigger,
            idempotency_key,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_role_follow_up_exact(
        &self,
        task_id: &str,
        role: &str,
        parent_execution_id: String,
        agent_id: Option<String>,
        prompt: String,
        trigger: &str,
        idempotency_key: String,
    ) -> Result<Execution> {
        validate_required("task_id", task_id)?;
        validate_required("role", role)?;
        validate_required("parent_execution_id", &parent_execution_id)?;
        let parent = ExecutionRepo::get_by_id(&*self.db, &parent_execution_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("execution", parent_execution_id.clone()))?;
        if parent.task_id != task_id || parent.role != role || parent.work_unit_id.is_none() {
            return Err(ServiceError::invalid_operation(
                "role follow-up requires the exact parent Execution and role bound to a WorkUnit",
            ));
        }
        let result = self
            .follow_up_execution(parent.id.clone(), prompt, agent_id, None, idempotency_key)
            .await?;
        if !result.idempotent_replay {
            self.start_execution(result.execution.id.clone()).await?;
            self.publish(ForgeEvent {
                event_type: "follow_up.dispatched".to_owned(),
                entity_id: task_id.to_owned(),
                timestamp: event_timestamp(),
                context: EventContext::FollowUpDispatched {
                    task_id: task_id.to_owned(),
                    parent_execution_id: parent.id,
                    execution_id: result.execution.id.clone(),
                    trigger: trigger.to_owned(),
                },
            });
        }
        ExecutionRepo::get_by_id(&*self.db, &result.execution.id)
            .await?
            .ok_or_else(|| ServiceError::not_found("execution", result.execution.id))
    }
}
