use db::SqliteDb;

use crate::{Result, ServiceError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CorrectionBarrier {
    pub repo_id: String,
    pub reason: String,
}

/// Shared SQL-backed correction fence. Preparation, dispatcher readiness, and
/// direct admission all read the same durable view. Provider Start and Execution
/// insertion repeat it in their own write transactions.
pub(crate) async fn pending(
    db: &SqliteDb,
    task_id: &str,
    work_unit_id: &str,
) -> Result<Option<CorrectionBarrier>> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT repo_id, reason
         FROM review_correction_execution_barrier
         WHERE task_id = ? AND work_unit_id = ?
         ORDER BY repo_id, reason
         LIMIT 1",
    )
    .bind(task_id)
    .bind(work_unit_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(row.map(|(repo_id, reason)| CorrectionBarrier { repo_id, reason }))
}

/// The existing pending correction owner for one immutable finding. A completed
/// owner remains pending until a terminal integration receipt exists; successful
/// integration releases the finding so a newer failing review may request the
/// next correction.
pub(crate) async fn existing_owner(
    db: &SqliteDb,
    task_id: &str,
    repo_id: &str,
    finding_id: &str,
) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT correction_work_unit_id
         FROM review_correction_ownership
         WHERE task_id = ? AND repo_id = ? AND finding_id = ?
           AND pending_owner = 1
         ORDER BY link_rowid
         LIMIT 1",
    )
    .bind(task_id)
    .bind(repo_id)
    .bind(finding_id)
    .fetch_optional(db.pool())
    .await?)
}

pub(crate) async fn reviewed_head(
    db: &SqliteDb,
    report_range_id: &str,
    task_id: &str,
    repo_id: &str,
) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT head_commit FROM review_range
         WHERE id = ? AND task_id = ? AND repo_id = ?",
    )
    .bind(report_range_id)
    .bind(task_id)
    .bind(repo_id)
    .fetch_optional(db.pool())
    .await?)
}

pub(crate) fn error(barrier: &CorrectionBarrier) -> ServiceError {
    let detail = if barrier.reason == "stale_integrated_base" {
        "the correction Workspace is behind the exact current integrated head; it must be reconciled by explicit recovery rather than rebased"
    } else {
        "an earlier same-repository correction is still pending integration"
    };
    ServiceError::Coordination {
        code: "review_correction_prerequisite_pending",
        message: format!("repository {}: {detail}", barrier.repo_id),
    }
}
