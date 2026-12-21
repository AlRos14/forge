//! Exact plan-checkpoint dependency barriers for WorkUnit launch.
//!
//! The migration derives the durable relation. This module is the read-side
//! projection used by launch preflight; the SQL triggers use the same views.

use std::collections::BTreeMap;

use db::SqliteDb;
use sqlx::Row;

use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewBarrierBlocker {
    pub work_unit_id: String,
    pub plan_key: String,
    pub repo_id: String,
    pub head_commit: String,
}

/// Active plan-checkpoint reviews that still block each candidate WorkUnit.
/// Ordered deterministically by candidate, plan key and repository.
pub async fn pending_blockers_for_task(
    db: &SqliteDb,
    task_id: &str,
) -> Result<Vec<ReviewBarrierBlocker>> {
    let rows = sqlx::query(
        "SELECT work_unit_id, plan_key, repo_id, head_commit
         FROM review_plan_checkpoint_candidate_barrier
         WHERE task_id = ? AND reviewed_pass = 0
         ORDER BY work_unit_id, plan_key, repo_id, head_commit",
    )
    .bind(task_id)
    .fetch_all(db.pool())
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ReviewBarrierBlocker {
                work_unit_id: row.try_get("work_unit_id")?,
                plan_key: row.try_get("plan_key")?,
                repo_id: row.try_get("repo_id")?,
                head_commit: row.try_get("head_commit")?,
            })
        })
        .collect()
}

/// Distinct consumers, even when several plan keys pin the same repository.
pub async fn waiting_by_repository(
    db: &SqliteDb,
    task_id: &str,
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut waiting = BTreeMap::<String, Vec<String>>::new();
    for blocker in pending_blockers_for_task(db, task_id).await? {
        let ids = waiting.entry(blocker.repo_id).or_default();
        if ids.last() != Some(&blocker.work_unit_id) {
            ids.push(blocker.work_unit_id);
        }
    }
    Ok(waiting)
}

/// Preflight messages keyed by blocked WorkUnit. The message names the exact
/// plan checkpoint and repository so a launch blocker is actionable without
/// exposing any review content or provider data.
pub async fn pending_blocker_messages(
    db: &SqliteDb,
    task_id: &str,
) -> Result<BTreeMap<String, String>> {
    let blockers = pending_blockers_for_task(db, task_id).await?;
    let mut messages: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for blocker in blockers {
        let label = format!(
            "plan checkpoint '{}' in repository {} at integrated head {}",
            blocker.plan_key, blocker.repo_id, blocker.head_commit
        );
        let labels = messages.entry(blocker.work_unit_id).or_default();
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    Ok(messages
        .into_iter()
        .map(|(work_unit_id, labels)| {
            (
                work_unit_id,
                format!(
                    "integrated prerequisite requires a current passing review for {}",
                    labels.join("; ")
                ),
            )
        })
        .collect())
}
