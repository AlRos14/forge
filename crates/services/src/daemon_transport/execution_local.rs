use std::sync::Arc;

use async_trait::async_trait;
use tracing::Instrument;

use crate::daemon_transport::providers::ExecutionProvider;
use crate::{Result, TaskService};

#[derive(Clone)]
pub struct EmbeddedExecutionProvider {
    task_service: Arc<TaskService>,
    task_executor: Arc<dyn executors::TaskExecutor>,
}

impl EmbeddedExecutionProvider {
    pub fn new(
        task_service: Arc<TaskService>,
        task_executor: Arc<dyn executors::TaskExecutor>,
    ) -> Self {
        Self {
            task_service,
            task_executor,
        }
    }
}

#[async_trait]
impl ExecutionProvider for EmbeddedExecutionProvider {
    fn accepts_snapshot_credentials(&self) -> bool {
        true
    }

    async fn start(
        &self,
        params: api_types::ExecutionStartParams,
    ) -> Result<api_types::ExecutionStartResult> {
        let execution_id = params.execution_id.clone();
        let task_service = Arc::clone(&self.task_service);
        let task_executor = Arc::clone(&self.task_executor);
        // The local provider owns dispatch. Persist acceptance before the task
        // can observe a pre-spawn failure; the caller's accepted receipt is an
        // idempotent replay of this exact event.
        task_service
            .record_embedded_provider_start_accepted(&execution_id)
            .await?;
        let dispatch_span = tracing::info_span!(
            "embedded_execution_dispatch",
            execution_id = %execution_id,
        );
        tokio::spawn(
            async move {
                if let Err(error) = task_service
                    .run_execution(execution_id.clone(), task_executor.as_ref())
                    .await
                {
                    tracing::error!(%error, "embedded execution dispatch failed");
                    // This task owns the entire in-process provider run. Once
                    // it returns, an accepted local Start cannot still be
                    // live, so the pre-dispatch fail-closed rule for
                    // unknown/duplicate external Starts does not apply.
                    if let Err(mark_error) = task_service
                        .fail_embedded_execution_after_dispatch(&execution_id, error.to_string())
                        .await
                    {
                        tracing::error!(
                            %mark_error,
                            "failed to terminalize embedded execution after dispatch failure"
                        );
                    }
                }
            }
            .instrument(dispatch_span),
        );
        Ok(api_types::ExecutionStartResult {
            execution_id: params.execution_id,
            accepted: true,
        })
    }

    async fn cancel(
        &self,
        params: api_types::ExecutionCancelParams,
    ) -> Result<api_types::ExecutionCancelResult> {
        self.task_executor.cancel(&params.execution_id).await?;
        Ok(api_types::ExecutionCancelResult {
            execution_id: params.execution_id,
            cancelled: true,
        })
    }
}
