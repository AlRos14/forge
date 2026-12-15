//! Retire redundant automatic corrections before allocating a workspace. The
//! immutable review ledger remains the only authority for resolving findings.
use super::TaskDispatcher;
use crate::{domain_event_service::DomainEventService, Result};
use db::{CreateDomainEvent, DomainEventRepo};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) const RETIREMENT: &str = "review_findings_already_fixed";

type Proof = (String, String, String);

const PROOFS: &str = "SELECT l.finding_id, f.anchor_commit, f.report_artifact_id
    FROM review_correction_link l
    JOIN review_finding_resolution f ON f.finding_id=l.finding_id
      AND f.task_id=l.task_id AND f.repo_id=l.repo_id AND f.outcome='fixed'
    JOIN review_range_report r ON r.report_artifact_id=f.report_artifact_id
      AND r.task_id=l.task_id AND r.repo_id=l.repo_id AND r.created_at>=l.created_at
    JOIN review_checkpoint c ON c.id=r.checkpoint_id AND c.state='reviewed'
      AND c.range_id=r.range_id AND c.head_commit=f.anchor_commit
    WHERE l.correction_work_unit_id=? ORDER BY l.finding_id,f.anchor_commit";

fn retirement_event(
    task: &str,
    unit: &str,
    version: i64,
    kind: &str,
    mut payload: Value,
    now: &str,
) -> CreateDomainEvent {
    payload["task_id"] = json!(task);
    payload["work_unit_id"] = json!(unit);
    payload["version"] = json!(version);
    payload["reason"] = json!(RETIREMENT);
    CreateDomainEvent {
        id: db::new_uuid_v4(),
        event_type: kind.to_owned(),
        entity_type: "work_unit".to_owned(),
        entity_id: unit.to_owned(),
        actor_type: "system".to_owned(),
        actor_id: None,
        scope_type: "task".to_owned(),
        scope_id: task.to_owned(),
        correlation_id: task.to_owned(),
        causation_id: None,
        causation_depth: 0,
        dedupe_key: Some(format!("{kind}:{unit}:{version}")),
        payload_json: payload.to_string(),
        created_at: now.to_owned(),
    }
}

impl TaskDispatcher {
    pub(super) async fn retire_fixed_corrections(&self, task: &str) -> Result<()> {
        // Drain serial chains from the front. Bound each dispatcher tick and
        // never hold a write lock while reading Git.
        let mut ancestry = BTreeMap::new();
        for _ in 0..32 {
            let candidates: Vec<(String, i64, String, String, i64)> = sqlx::query_as(
                "SELECT work_unit_id,version,repo_id,head_sha,authorization_version
                 FROM review_correction_retirement WHERE task_id=? AND head_sha IS NOT NULL
                 ORDER BY work_unit_id",
            )
            .bind(task)
            .fetch_all(self.db.pool())
            .await?;
            let mut changed = false;
            for (unit, version, repo, head, authorization) in candidates {
                let proofs: Vec<Proof> = sqlx::query_as(PROOFS)
                    .bind(&unit)
                    .fetch_all(self.db.pool())
                    .await?;
                let mut verified = BTreeMap::new();
                for (finding, anchor, report) in &proofs {
                    let key = (repo.clone(), anchor.clone(), head.clone());
                    let applies = if anchor == &head {
                        true
                    } else if let Some(value) = ancestry.get(&key) {
                        *value
                    } else {
                        let path: Option<String> = sqlx::query_scalar(
                            "SELECT w.worktree_path FROM workspace_scope s JOIN workspace w
                             ON w.id=s.workspace_id AND w.task_id=s.task_id WHERE s.task_id=?
                             AND s.repo_id=? AND s.scope_kind='integration' AND w.status='ready'",
                        )
                        .bind(task)
                        .bind(&repo)
                        .fetch_optional(self.db.pool())
                        .await?;
                        let Some(path) = path else { continue };
                        let value = git::is_ancestor(std::path::Path::new(&path), anchor, &head)
                            .await
                            .unwrap_or(false);
                        ancestry.insert(key, value);
                        value
                    };
                    if applies {
                        verified.insert(finding, report);
                    }
                }
                if verified.is_empty() || proofs.iter().any(|(id, _, _)| !verified.contains_key(id))
                {
                    continue;
                }
                let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
                let current: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM review_correction_retirement WHERE task_id=?
                     AND work_unit_id=? AND version=? AND repo_id=? AND head_sha=?
                     AND authorization_version=? AND (SELECT COUNT(*) FROM review_correction_link
                     WHERE correction_work_unit_id=?)=?)",
                )
                .bind(task)
                .bind(&unit)
                .bind(version)
                .bind(&repo)
                .bind(&head)
                .bind(authorization)
                .bind(&unit)
                .bind(verified.len() as i64)
                .fetch_one(&mut *tx)
                .await?;
                if !current
                    || sqlx::query_as::<_, Proof>(PROOFS)
                        .bind(&unit)
                        .fetch_all(&mut *tx)
                        .await?
                        != proofs
                {
                    tx.rollback().await?;
                    continue;
                }
                // V217 excludes pinned/started consumers and any edge other
                // than the ordering edge generated by this exact report.
                let now = db::now_rfc3339();
                let successors: Vec<String> = sqlx::query_scalar(
                    "DELETE FROM work_unit_dependency WHERE task_id=? AND depends_on_work_unit_id=?
                     RETURNING work_unit_id",
                )
                .bind(task)
                .bind(&unit)
                .fetch_all(&mut *tx)
                .await?;
                let mut events = Vec::new();
                for next in successors {
                    let revision: i64 = sqlx::query_scalar(
                        "UPDATE work_unit SET version=version+1,updated_at=?
                         WHERE task_id=? AND id=? AND status='open' RETURNING version",
                    )
                    .bind(&now)
                    .bind(task)
                    .bind(&next)
                    .fetch_one(&mut *tx)
                    .await?;
                    let event = retirement_event(
                        task,
                        &next,
                        revision,
                        "work_unit.dependency_removed",
                        json!({"depends_on_work_unit_id":unit}),
                        &now,
                    );
                    events.push(self.db.append_event_in_tx(&mut tx, &event).await?);
                }
                let revision: i64 = sqlx::query_scalar(
                    "UPDATE work_unit SET status='cancelled',version=version+1,updated_at=?
                     WHERE task_id=? AND id=? AND version=? AND status='open' RETURNING version",
                )
                .bind(&now)
                .bind(task)
                .bind(&unit)
                .bind(version)
                .fetch_one(&mut *tx)
                .await?;
                let event = retirement_event(
                    task,
                    &unit,
                    revision,
                    "work_unit.cancelled",
                    json!({"status":"cancelled","repo_id":repo,"head_commit":head,
                        "authorization_version":authorization,"finding_reports":verified}),
                    &now,
                );
                events.push(self.db.append_event_in_tx(&mut tx, &event).await?);
                tx.commit().await?;
                for event in events {
                    DomainEventService::publish_committed_hint(&self.event_bus, &event);
                }
                changed = true;
            }
            if !changed {
                break;
            }
        }
        Ok(())
    }
}
