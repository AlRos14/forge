//! Exact reviewer-owned regeneration of an invalid range report. Coordination
//! authorizes the retry; the ordinary dispatcher owns the worker and provider.
use crate::{Result, ServiceError};
use db::{DomainEventRepo, ExecutionRepo, SqliteDb};
use events::EventBus;
use serde_json::{json, Value};
use sqlx::{Row, Sqlite, Transaction};
use std::sync::Arc;

pub(crate) const INVALID_REPORT_PREFIX: &str = "completed Review Execution result could not be materialized: coordination review.report.invalid_findings:";

pub(crate) async fn record_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    source_id: &str,
    requested_event_id: &str,
) -> Result<()> {
    sqlx::query("INSERT OR IGNORE INTO review_report_repair(source_execution_id,task_id,work_unit_id,work_unit_version,
        checkpoint_id,range_id,input_findings_digest,authorization_version,team_digest,envelope_digest,
        requested_event_id,state,version,created_at,updated_at)
      SELECT source.id,source.task_id,unit.id,unit.version,frozen.checkpoint_id,frozen.range_id,
        frozen.input_findings_digest,c.authorization_version,c.team_digest,c.envelope_digest,?,'queued',1,?,?
      FROM execution source JOIN work_unit unit ON unit.id=source.work_unit_id AND unit.task_id=source.task_id
      JOIN work_unit_review_range frozen ON frozen.review_work_unit_id=unit.id
      JOIN task_coordination c ON c.task_id=unit.task_id AND c.mode!='manual' AND c.coordinator_actor_kind='agent' AND c.coordinator_actor_id IS NOT NULL
      WHERE source.id=? AND source.status='failed' AND source.actor_kind='agent' AND unit.status='open'
       AND unit.version=source.work_unit_version AND unit.assigned_actor_kind=source.actor_kind
       AND unit.assigned_actor_id=source.actor_id AND instr(source.error,?)=1
       AND source.id=(SELECT latest.id FROM execution latest WHERE latest.work_unit_id=unit.id
                      ORDER BY latest.created_at DESC,latest.id DESC LIMIT 1)")
      .bind(requested_event_id).bind(db::now_rfc3339()).bind(db::now_rfc3339())
      .bind(source_id).bind(INVALID_REPORT_PREFIX).execute(&mut **tx).await?;
    Ok(())
}

/// A durable repair must be explicitly authorized even when a caller skips the
/// readiness projection. The migration also fences exact Execution admission.
pub(crate) async fn blocks_dispatch(db: &SqliteDb, work_unit_id: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM execution source
        JOIN work_unit_review_range frozen ON frozen.review_work_unit_id=source.work_unit_id
        JOIN work_unit unit ON unit.id=source.work_unit_id AND unit.version=source.work_unit_version
          AND unit.assigned_actor_kind=source.actor_kind AND unit.assigned_actor_id=source.actor_id
        JOIN task_coordination c ON c.task_id=source.task_id AND c.mode!='manual' AND c.revoked_at IS NULL AND c.team_stale=0 AND c.coordinator_actor_kind='agent'
        WHERE source.work_unit_id=? AND source.status='failed' AND instr(source.error,?)=1
         AND source.id=(SELECT latest.id FROM execution latest WHERE latest.work_unit_id=?
                        ORDER BY latest.created_at DESC,latest.id DESC LIMIT 1)
         AND NOT EXISTS(SELECT 1 FROM review_report_repair_source_current current
           WHERE current.source_execution_id=source.id AND current.state='authorized'))",
    )
    .bind(work_unit_id)
    .bind(INVALID_REPORT_PREFIX)
    .bind(work_unit_id)
    .fetch_one(db.pool())
    .await?)
}

async fn complete_action_receipts(
    tx: &mut Transaction<'_, Sqlite>,
    source_id: &str,
    coordinator_id: &str,
) -> Result<()> {
    let digest = crate::orchestrator_runtime::report_repair_action_digest(source_id)?;
    sqlx::query("UPDATE orchestrator_action SET state='completed',updated_at=?
      WHERE execution_id=? AND action_type='review_report_repair'
       AND action_digest=? AND state='reserved'
       AND EXISTS(SELECT 1 FROM review_report_repair repair
         JOIN execution coordinator ON coordinator.id=repair.coordinator_execution_id
         WHERE repair.source_execution_id=? AND repair.coordinator_execution_id=orchestrator_action.execution_id
          AND repair.state IN ('authorized','retrying','reported')
          AND coordinator.status='completed' AND coordinator.task_id=repair.task_id)")
      .bind(db::now_rfc3339()).bind(coordinator_id).bind(digest).bind(source_id)
      .execute(&mut **tx).await?;
    Ok(())
}

pub async fn authorize(db: &SqliteDb, source_id: &str, coordinator_id: &str) -> Result<()> {
    let mut tx = db.pool().begin_with("BEGIN IMMEDIATE").await?;
    let row=sqlx::query("SELECT state,coordinator_execution_id FROM review_report_repair WHERE source_execution_id=?")
      .bind(source_id).fetch_optional(&mut *tx).await?.ok_or_else(|| ServiceError::invalid_operation("No exact invalid-report recovery exists"))?;
    let state: String = row.try_get("state")?;
    if matches!(state.as_str(), "authorized" | "retrying" | "reported")
        && row
            .try_get::<Option<String>, _>("coordinator_execution_id")?
            .as_deref()
            == Some(coordinator_id)
    {
        complete_action_receipts(&mut tx, source_id, coordinator_id).await?;
        tx.commit().await?;
        return Ok(());
    }
    let changed=sqlx::query("UPDATE review_report_repair SET state='authorized',coordinator_execution_id=?,version=version+1,updated_at=?
       WHERE source_execution_id=? AND state='queued'")
      .bind(coordinator_id).bind(db::now_rfc3339()).bind(source_id).execute(&mut *tx).await?;
    if changed.rows_affected() != 1 {
        return Err(ServiceError::conflict(
            "The exact review-report recovery changed",
        ));
    }
    complete_action_receipts(&mut tx, source_id, coordinator_id).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn context(db: &SqliteDb, task_id: &str, event_id: &str) -> Result<Option<Value>> {
    let row = sqlx::query(
        "SELECT current.* FROM review_report_repair_source_current current
      WHERE current.task_id=? AND current.requested_event_id=? AND current.state='queued'",
    )
    .bind(task_id)
    .bind(event_id)
    .fetch_optional(db.pool())
    .await?;
    row.map(|r| Ok(json!({
      "source_execution_id":r.try_get::<String,_>("source_execution_id")?,
      "work_unit_id":r.try_get::<String,_>("work_unit_id")?,
      "work_unit_version":r.try_get::<i64,_>("work_unit_version")?,
      "checkpoint_id":r.try_get::<String,_>("checkpoint_id")?,
      "range_id":r.try_get::<String,_>("range_id")?,
      "validation_error":r.try_get::<String,_>("validation_error")?,
      "required_action":{"type":"repair_review_report","source_execution_id":r.try_get::<String,_>("source_execution_id")?},
      "instructions":"Ask the exact assigned independent reviewer to regenerate its invalid report by emitting repair_review_report. Forge supplies the validation error and the full frozen review schema to its normal next Execution. Preserve the same reviewer, WorkUnit, range and input findings. The reviewer owns its judgments. Do not edit the report yourself, create replacement work, pass a Gate, or infer acceptance. If authority or retry budget is unavailable, explain the exact blocker."
    }))).transpose()
}

pub(crate) async fn feedback(db: &SqliteDb, work_unit_id: &str) -> Result<Option<String>> {
    let row = sqlx::query(
        "SELECT repair.source_execution_id,source.error FROM review_report_repair repair
      JOIN execution source ON source.id=repair.source_execution_id
      WHERE repair.work_unit_id=? AND repair.state IN ('authorized','retrying')
      ORDER BY repair.created_at DESC,repair.source_execution_id DESC LIMIT 1",
    )
    .bind(work_unit_id)
    .fetch_optional(db.pool())
    .await?;
    row.map(|r| {
      let id:String=r.try_get("source_execution_id")?;let error:String=r.try_get("error")?;
      if error.len()>8192 {return Err(ServiceError::invalid_operation("Review validation feedback exceeds its explicit context bound"));}
      Ok(format!("REPAIR YOUR INVALID REVIEW REPORT (source Execution {id}).\nForge rejected the previous output: {error}\nRegenerate the complete report under the exact frozen review contract below. Keep severity strictly P0, P1, P2 or P3; put the finding's title in title. Check every schema field and emit exactly one FORGE_RESULT line. Preserve your independent judgments and evidence. This is report correction over the unchanged subject, not implementation work or permission to write files or contact providers."))
    }).transpose()
}

/// Recover source-local records after a crash or an explicitly approved retry
/// override. Earlier generic failure/exhaustion receipts remain immutable.
pub(crate) async fn recover(db: &Arc<SqliteDb>, bus: &Arc<EventBus>) -> Result<()> {
    // A prior version could commit the exact authorization before completing
    // its action receipt. Reconcile only that proven effect and typed digest;
    // do not replay cognition, rewrite failures or grant another retry.
    let receipts: Vec<(String, String)> = sqlx::query_as("SELECT DISTINCT repair.source_execution_id,repair.coordinator_execution_id
      FROM review_report_repair repair JOIN orchestrator_action action
        ON action.execution_id=repair.coordinator_execution_id AND action.action_type='review_report_repair' AND action.state='reserved'
      WHERE repair.state IN ('authorized','retrying','reported') LIMIT 16")
      .fetch_all(db.pool()).await?;
    for (source, coordinator) in receipts {
        let mut tx = db.pool().begin_with("BEGIN IMMEDIATE").await?;
        complete_action_receipts(&mut tx, &source, &coordinator).await?;
        tx.commit().await?;
    }
    let ids:Vec<String>=sqlx::query_scalar("SELECT source.id FROM execution source
      JOIN work_unit unit ON unit.id=source.work_unit_id AND unit.status='open'
      JOIN work_unit_review_range frozen ON frozen.review_work_unit_id=unit.id
      JOIN task_coordination c ON c.task_id=source.task_id AND c.mode!='manual' AND c.revoked_at IS NULL AND c.team_stale=0
      JOIN task_dispatch d ON d.task_id=source.task_id AND d.state='running'
      JOIN task_lifecycle l ON l.task_id=source.task_id AND l.state IN ('ready','active')
      WHERE source.status='failed' AND instr(source.error,?)=1
       AND source.id=(SELECT latest.id FROM execution latest WHERE latest.work_unit_id=unit.id ORDER BY latest.created_at DESC,latest.id DESC LIMIT 1)
       AND (NOT EXISTS(SELECT 1 FROM review_report_repair repair WHERE repair.source_execution_id=source.id)
         OR EXISTS(SELECT 1 FROM review_report_repair repair JOIN domain_event event ON event.id=repair.requested_event_id
             WHERE repair.source_execution_id=source.id AND repair.state='queued' AND event.event_type='task.retry_budget_exhausted'))
      ORDER BY source.updated_at,source.id LIMIT 16")
      .bind(INVALID_REPORT_PREFIX).fetch_all(db.pool()).await?;
    for id in ids {
        let source = ExecutionRepo::get_by_id(&**db, &id)
            .await?
            .ok_or_else(|| ServiceError::not_found("Execution", id.clone()))?;
        let mut tx = db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let pending:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM review_report_repair repair JOIN domain_event event ON event.id=repair.requested_event_id
          WHERE repair.source_execution_id=? AND (repair.state!='queued' OR event.event_type='task.rework_requested'))")
          .bind(&id).fetch_one(&mut *tx).await?;
        if pending {
            tx.commit().await?;
            continue;
        }
        let event=db::CreateDomainEvent{id:db::new_uuid_v4(),event_type:"task.rework_requested".to_owned(),entity_type:"task".to_owned(),entity_id:source.task_id.clone(),actor_type:"system".to_owned(),actor_id:None,scope_type:"task".to_owned(),scope_id:source.task_id.clone(),correlation_id:id.clone(),causation_id:None,causation_depth:0,dedupe_key:Some(format!("review-report-repair-recovery:{id}")),payload_json:json!({"task_id":source.task_id,"failure_kind":"execution_failed","failure_ref":id,"review_report_repair":true}).to_string(),created_at:db::now_rfc3339()};
        let event = DomainEventRepo::append_event_in_tx(&**db, &mut tx, &event).await?;
        record_in_tx(&mut tx, &id, &event.id).await?;
        sqlx::query(
            "UPDATE review_report_repair SET requested_event_id=?,version=version+1,updated_at=?
          WHERE source_execution_id=? AND state='queued' AND requested_event_id!=?",
        )
        .bind(&event.id)
        .bind(db::now_rfc3339())
        .bind(&id)
        .bind(&event.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        crate::DomainEventService::publish_committed_hint(bus, &event);
    }
    sqlx::query("UPDATE review_report_repair SET state='reported',version=version+1,updated_at=? WHERE state='retrying'
      AND EXISTS(SELECT 1 FROM review_range_report report WHERE report.execution_id=review_report_repair.retry_execution_id)")
      .bind(db::now_rfc3339()).execute(db.pool()).await?;
    sqlx::query("UPDATE review_report_repair SET state='superseded',version=version+1,updated_at=? WHERE state='retrying'
      AND EXISTS(SELECT 1 FROM execution child WHERE child.id=review_report_repair.retry_execution_id AND child.status IN ('failed','cancelled'))")
      .bind(db::now_rfc3339()).execute(db.pool()).await?;
    Ok(())
}
