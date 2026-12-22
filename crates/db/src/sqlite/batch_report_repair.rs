//! Exact Project batch authority for one invalid range report recovery.
use super::*;
use crate::BatchReportRepairState;
use sqlx::SqliteConnection;

pub(super) struct BatchReportRepair {
    batch_id: String,
    task_id: String,
    authorization_version: i64,
    batch_state: String,
    coordinator_task_role_id: Option<String>,
    coordinator_actor_id: Option<String>,
    is_current: bool,
}

impl BatchReportRepair {
    pub(super) fn admits(&self, task_id: &str, task_role_id: &str, actor_id: &str) -> bool {
        self.is_current
            && self.task_id == task_id
            && self.coordinator_task_role_id.as_deref() == Some(task_role_id)
            && self.coordinator_actor_id.as_deref() == Some(actor_id)
    }
}

pub(super) async fn load(
    connection: &mut SqliteConnection,
    event_id: &str,
) -> Result<Option<BatchReportRepair>> {
    sqlx::query(include_str!("batch_report_repair.sql"))
        .bind(event_id)
        .fetch_optional(connection)
        .await?
        .map(|row| {
            Ok(BatchReportRepair {
                batch_id: row.try_get("batch_id")?,
                task_id: row.try_get("task_id")?,
                authorization_version: row.try_get("authorization_version")?,
                batch_state: row.try_get("batch_state")?,
                coordinator_task_role_id: row.try_get("coordinator_task_role_id")?,
                coordinator_actor_id: row.try_get("coordinator_actor_id")?,
                is_current: row.try_get("is_current")?,
            })
        })
        .transpose()
}

/// Link a repair coordinator to its batch in the transaction that admits the
/// Execution, so Provider Start applies the same live batch fence as it does
/// for a typed coordination request. Other wakes are left unlinked and keep
/// failing closed at Provider Start.
pub(super) async fn bind_coordinator(
    connection: &mut SqliteConnection,
    wake_id: &str,
    execution: &Execution,
) -> Result<()> {
    let event_id: Option<String> = sqlx::query_scalar(
        "SELECT wake.event_id FROM orchestrator_wake wake
         JOIN review_report_repair repair
           ON repair.task_id = wake.task_id AND repair.requested_event_id = wake.event_id
         JOIN task_coordination c ON c.task_id = wake.task_id
         JOIN project_plan_batch_coordination_authorization a
           ON a.task_id = c.task_id AND a.authorization_version = c.authorization_version
         WHERE wake.id = ? AND wake.actor_kind = 'agent'",
    )
    .bind(wake_id)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(event_id) = event_id else {
        return Ok(());
    };
    let repair = load(connection, &event_id)
        .await?
        .filter(|repair| repair.is_current && repair.task_id == execution.task_id)
        .ok_or(DbError::ProjectPlanBatchInactive)?;
    sqlx::query(
        "INSERT INTO project_plan_batch_execution(
             execution_id, batch_id, task_id, authorization_version
         ) VALUES (?, ?, ?, ?)",
    )
    .bind(&execution.id)
    .bind(&repair.batch_id)
    .bind(&repair.task_id)
    .bind(repair.authorization_version)
    .execute(connection)
    .await?;
    Ok(())
}

/// Runs on every Orchestrator cycle, so it starts from the few queued repairs.
/// Joining the currentness view directly lets SQLite scan every Agent Execution.
const UNLINKED_REPAIR_EVENTS_SQL: &str = "SELECT event.id
     FROM review_report_repair repair
     JOIN domain_event event
       ON event.id = repair.requested_event_id
      AND event.event_type = 'task.rework_requested'
     JOIN project_plan_batch_execution source
       ON source.execution_id = repair.source_execution_id
      AND source.task_id = repair.task_id
      AND source.authorization_version = repair.authorization_version
     JOIN project_plan_batch b ON b.id = source.batch_id AND b.state = 'running'
     WHERE repair.state = 'queued'
       AND NOT EXISTS (
         SELECT 1 FROM orchestrator_wake wake
         WHERE wake.event_id = event.id AND wake.task_id = repair.task_id
           AND wake.actor_kind = 'agent'
       )
       AND EXISTS (
         SELECT 1 FROM review_report_repair_source_current current
         WHERE current.source_execution_id = repair.source_execution_id
       )
     ORDER BY event.sequence LIMIT ?";

impl SqliteDb {
    /// `None` means the event is not the current request of a queued repair
    /// whose failed reviewer attempt belongs to a Project batch.
    pub async fn batch_report_repair_state(
        &self,
        event_id: &str,
    ) -> Result<Option<BatchReportRepairState>> {
        let mut connection = self.pool.acquire().await?;
        Ok(load(&mut connection, event_id).await?.map(|repair| {
            if repair.is_current {
                BatchReportRepairState::Current
            } else if matches!(repair.batch_state.as_str(), "running" | "paused") {
                BatchReportRepairState::Waiting
            } else {
                BatchReportRepairState::Inactive
            }
        }))
    }

    /// Repair requests of running batches that never produced a wake. The
    /// original event may already be acknowledged by the consumer.
    pub async fn list_unlinked_batch_report_repair_events(
        &self,
        limit: i64,
    ) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(UNLINKED_REPAIR_EVENTS_SQL)
            .bind(limit.clamp(1, 100))
            .fetch_all(&self.pool)
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::UNLINKED_REPAIR_EVENTS_SQL;
    use crate::{create_sqlite_pool, run_migrations};
    use sqlx::Row;

    #[tokio::test]
    async fn review_range_batch_repair_scan_never_starts_from_all_executions() {
        let pool = create_sqlite_pool("sqlite::memory:").await.expect("pool");
        run_migrations(&pool).await.expect("migrations");
        let plan: Vec<String> =
            sqlx::query(&format!("EXPLAIN QUERY PLAN {UNLINKED_REPAIR_EVENTS_SQL}"))
                .bind(100_i64)
                .fetch_all(&pool)
                .await
                .expect("query plan")
                .iter()
                .map(|row| row.get("detail"))
                .collect();
        assert!(
            plan.first()
                .is_some_and(|step| step.split_whitespace().nth(1) == Some("repair")),
            "queued repairs must drive the scan: {plan:#?}"
        );
        assert!(
            plan.iter()
                .all(|step| !step.contains("idx_execution_actor")),
            "the scan must reach Executions by identity: {plan:#?}"
        );
    }
}
