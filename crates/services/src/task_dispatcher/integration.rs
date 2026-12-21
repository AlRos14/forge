//! Deterministic local continuation of exact plan/quality/rework results.
//!
//! The dispatcher starts ready scopes, but a completed repository result is not
//! integrated by completion alone. While the Task dispatch intent is `running`,
//! this recovery scan asks the WorkUnit service to continue only the exact
//! authorization- and source-bound result. The WorkUnit service and its
//! repository admission transaction own the current authority and idempotency
//! checks; this scan is only candidate discovery.

use crate::Result;

use super::TaskDispatcher;

impl TaskDispatcher {
    pub(super) async fn integrate_eligible_work_units(&self) -> Result<u64> {
        let work_unit_ids: Vec<String> = sqlx::query_scalar(
            "SELECT unit.id
             FROM work_unit unit
             LEFT JOIN task_dispatch dispatch ON dispatch.task_id = unit.task_id
             LEFT JOIN task_lifecycle lifecycle ON lifecycle.task_id = unit.task_id
             LEFT JOIN task_coordination coordination ON coordination.task_id = unit.task_id
             WHERE EXISTS (
                 SELECT 1 FROM work_unit_auto_integration_receipt receipt
                 WHERE receipt.task_id = unit.task_id
                   AND receipt.work_unit_id = unit.id AND receipt.state = 'running'
             ) OR (
                 unit.status = 'completed' AND unit.requires_integration = 1
                 AND dispatch.state = 'running'
                 AND lifecycle.state IN ('backlog', 'ready', 'active')
                 AND coordination.mode = 'prepare_and_execute'
                 AND coordination.revoked_at IS NULL AND coordination.team_stale = 0
                 AND NOT EXISTS (
                     SELECT 1 FROM work_unit_auto_integration_receipt receipt
                     WHERE receipt.task_id = unit.task_id
                       AND receipt.work_unit_id = unit.id
                       AND receipt.state IN ('succeeded', 'conflict', 'failed')
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM work_unit_integration integration
                     WHERE integration.task_id = unit.task_id
                       AND integration.work_unit_id = unit.id
                 )
             )
             ORDER BY unit.updated_at, unit.id",
        )
        .fetch_all(self.db.pool())
        .await?;
        let service = self.task_service.orchestrator_work_unit_service();
        let mut integrated = 0;
        for work_unit_id in work_unit_ids {
            if self.is_stopped() {
                break;
            }
            match service.continue_automatic_integration(&work_unit_id).await {
                Ok(true) => integrated += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(
                        work_unit_id = %work_unit_id,
                        %error,
                        "automatic WorkUnit integration remains pending"
                    );
                }
            }
        }
        if integrated > 0 {
            tracing::info!(
                integrated_work_units = integrated,
                "task dispatcher integrated completed authorized results"
            );
        }
        Ok(integrated)
    }
}
