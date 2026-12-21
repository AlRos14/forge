//! Post-integration check trigger (plan coordinator-verification-and-pr-loop,
//! node C3). After a WorkUnit integration succeeds, every
//! `trigger = after_integration` catalog pin of the Task's current coordination
//! envelope is enqueued against the exact integration Workspace, before any
//! merge-readiness evaluation can consult it. Enqueue is idempotent per exact
//! subject: a new integration commit yields a new request and the previous run
//! stays as history.

use db::{
    EnvelopeCheckTrigger, SqliteDb, TaskCoordinationMode, TaskCoordinationRepo, TaskRepo,
    ValidationCheckRequestTrigger, ValidationCheckSubjectKind,
};
use events::EventBus;

use crate::{
    task_coordination::CoordinationEnvelope,
    validation_check_runner::{enqueue_check_request, EnqueueCheckRequest},
    Result,
};

/// Enqueue the Task's `after_integration` checks. Returns how many requests
/// exist for the current subject (new or replayed). A Task without current
/// coordination authority or pins is a no-op. Per-pin failures are logged and
/// skipped so one stale pin cannot block the others.
pub(crate) async fn enqueue_after_integration(
    db: &SqliteDb,
    event_bus: &EventBus,
    task_id: &str,
    repo_id: &str,
) -> Result<usize> {
    let Some(coordination) = TaskCoordinationRepo::get_task_coordination(db, task_id)
        .await?
        .filter(|coordination| {
            coordination.revoked_at.is_none()
                && coordination.mode != TaskCoordinationMode::Manual
                && !coordination.team_stale
        })
    else {
        return Ok(0);
    };
    let Ok(envelope) = serde_json::from_str::<CoordinationEnvelope>(&coordination.envelope_json)
    else {
        return Ok(0);
    };
    let pins: Vec<_> = envelope
        .validation_checks
        .iter()
        .filter(|pin| pin.trigger == EnvelopeCheckTrigger::AfterIntegration)
        .collect();
    if pins.is_empty() {
        return Ok(0);
    }
    let Some(task) = TaskRepo::get_by_id(db, task_id, false).await? else {
        return Ok(0);
    };
    let missing = crate::validation_prerequisites::inspect(db, task_id).await?;
    let mut enqueued = 0;
    for pin in pins {
        if missing
            .iter()
            .any(|m| m.repo_id == repo_id && m.key == pin.check_key)
        {
            continue;
        }
        if let Some(id) = &pin.definition_id {
            let applies: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM validation_check_definition WHERE id=? AND (repo_id IS NULL OR repo_id=?))"
            ).bind(id).bind(repo_id).fetch_one(db.pool()).await?;
            if !applies {
                continue;
            }
        }
        let outcome = enqueue_check_request(
            db,
            event_bus,
            EnqueueCheckRequest {
                task_id: task.id.clone(),
                repo_id: repo_id.to_owned(),
                check_key: pin.check_key.clone(),
                trigger: ValidationCheckRequestTrigger::AfterIntegration,
                subject_kind: ValidationCheckSubjectKind::TaskIntegration,
                subject_id: task.id.clone(),
                subject_version: task.version,
                baseline: false,
                requested_by_request_id: None,
                requested_by_execution_id: None,
                reason: None,
            },
        )
        .await;
        match outcome {
            Ok(_) => enqueued += 1,
            Err(error) => tracing::warn!(
                task_id = %task.id,
                repo_id,
                check_key = %pin.check_key,
                %error,
                "after-integration validation check was not enqueued"
            ),
        }
    }
    Ok(enqueued)
}

// A scheduling preference for explicitly selected checks. Manual reviews,
// Gate evaluation and the coverage ledger keep their separate semantics.
// No implicit approval on missing evidence or a failure to start.
pub(crate) async fn ready_for_automatic_review(
    db: &SqliteDb,
    bus: Option<&EventBus>,
    task: &db::Task,
    repo_id: &str,
    workspace_id: &str,
    head: &str,
) -> Result<bool> {
    let Some(c) = TaskCoordinationRepo::get_task_coordination(db, &task.id)
        .await?
        .filter(|c| c.revoked_at.is_none() && c.mode != TaskCoordinationMode::Manual)
    else {
        return Ok(true);
    };
    if !c.envelope_json.contains("before_review") {
        return Ok(true);
    }
    let envelope: CoordinationEnvelope = serde_json::from_str(&c.envelope_json)
        .map_err(|_| crate::ServiceError::invalid_operation("Cannot read validation checks"))?;
    let missing = crate::validation_prerequisites::inspect(db, &task.id).await?;
    let mut ready = true;
    for pin in envelope
        .validation_checks
        .iter()
        .filter(|pin| pin.before_review)
    {
        if missing
            .iter()
            .any(|m| m.repo_id == repo_id && m.key == pin.check_key)
        {
            ready = false;
            continue;
        }
        let Some(id) = &pin.definition_id else {
            return Ok(false);
        };
        let Some(definition) = db::ValidationCatalogRepo::get_validation_check_definition(db, id)
            .await?
            .filter(|d| {
                d.project_id == task.project_id && d.definition_digest == pin.definition_digest
            })
        else {
            return Ok(false);
        };
        if definition
            .repo_id
            .as_deref()
            .is_some_and(|id| id != repo_id)
        {
            continue;
        }
        if c.team_stale || definition.state != db::ValidationCheckState::Active {
            return Ok(false);
        }
        let outcome = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM validation_run v JOIN current_validation_check_request a ON a.id=q.id
                     WHERE v.id=q.candidate_run_id AND v.check_request_id=q.id AND q.state='completed'
                       AND v.status='passed' AND v.workspace_id=q.workspace_id AND v.commit_sha=q.commit_sha
                       AND v.workspace_snapshot_digest=q.workspace_snapshot_digest)
             FROM validation_check_request q
             WHERE q.task_id=? AND q.authorization_version=? AND q.check_definition_id=?
               AND q.workspace_id=? AND q.commit_sha=? AND q.trigger_kind='after_integration'
               AND q.subject_kind='task_integration' AND q.definition_digest=? AND q.baseline=0
             ORDER BY q.created_at DESC,q.id DESC LIMIT 1",
        ).bind(&task.id).bind(c.authorization_version).bind(id).bind(workspace_id)
          .bind(head).bind(&pin.definition_digest).fetch_optional(db.pool()).await?;
        if let Some(passed) = outcome {
            ready &= passed;
            continue;
        }
        ready = false;
        // The integration notification can race the scheduler or be lost on
        // restart. Replay only the current authorized subject, idempotently.
        if let Some(event_bus) = bus {
            if let Err(error) = crate::validation_check_runner::enqueue_bound_check(
                db,
                event_bus,
                EnqueueCheckRequest {
                    task_id: task.id.clone(),
                    repo_id: repo_id.to_owned(),
                    check_key: pin.check_key.clone(),
                    trigger: ValidationCheckRequestTrigger::AfterIntegration,
                    subject_kind: ValidationCheckSubjectKind::TaskIntegration,
                    subject_id: task.id.clone(),
                    subject_version: task.version,
                    baseline: false,
                    requested_by_request_id: None,
                    requested_by_execution_id: None,
                    reason: None,
                },
                Some((c.authorization_version, workspace_id, head)),
            )
            .await
            {
                // A stale candidate or a busy workspace delays only this repository.
                tracing::warn!(
                    task_id = %task.id,
                    repo_id,
                    check_key = %pin.check_key,
                    %error,
                    "cannot enqueue the check required before automatic review"
                );
            }
        }
    }
    Ok(ready)
}
