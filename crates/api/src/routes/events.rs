use std::{convert::Infallible, sync::Arc};

use api_types::{EventTicketResponse, PublicEventEnvelope, PublicEventType};
use axum::{
    extract::State,
    response::sse::{Event, KeepAlive, Sse},
    Json,
};
use db::{DomainEvent, DomainEventRepo, ProjectMemberRepo, ProjectRepo, SqliteDb, TaskRepo};
use serde_json::{json, Map, Value};
use tokio_stream::{wrappers::BroadcastStream, StreamExt};

use crate::{routes::auth::AuthenticatedUser, state::AppState};

pub async fn issue_event_ticket(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> Json<EventTicketResponse> {
    let (ticket, expires_at) = state.sse_tickets.issue(&user);
    Json(EventTicketResponse { ticket, expires_at })
}

pub async fn stream_events(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let mut shutdown = state.shutdown_signal.subscribe();
    let shutdown_requested = async move {
        if *shutdown.borrow_and_update() {
            return;
        }

        while shutdown.changed().await.is_ok() {
            if *shutdown.borrow_and_update() {
                return;
            }
        }
    };

    let db = Arc::clone(&state.db);
    let user_id = user.user_id;
    let is_admin = user.is_admin;
    let stream = BroadcastStream::new(state.event_bus.subscribe()).then(move |result| {
        let db = Arc::clone(&db);
        let user_id = user_id.clone();
        async move {
            let public_event = match result {
                Ok(hint) if hint.event_type == "domain_event.committed" => {
                    match DomainEventRepo::get_event(&*db, &hint.entity_id).await {
                        Ok(Some(event)) => project_domain_event(&event),
                        _ => None,
                    }
                }
                Ok(hint) => project_runtime_hint(&hint),
                Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(skipped)) => {
                    Some(PublicEventEnvelope {
                        event_type: PublicEventType::EventsResyncRequired,
                        entity_id: "events.resync_required".to_owned(),
                        timestamp: events::event_timestamp(),
                        event_id: None,
                        sequence: None,
                        entity_type: None,
                        scope_type: None,
                        scope_id: None,
                        payload: Some(json!({
                            "reason": "subscriber_lagged",
                            "skipped": skipped,
                        })),
                    })
                }
            };
            match public_event {
                Some(event) if public_event_is_visible(&db, &user_id, is_admin, &event).await => {
                    Some(Ok(to_sse_event(event)))
                }
                _ => None,
            }
        }
    });
    let stream = stream.filter_map(|event| event);

    Sse::new(futures_util::StreamExt::take_until(
        stream,
        shutdown_requested,
    ))
    .keep_alive(KeepAlive::default())
}

fn to_sse_event(event: PublicEventEnvelope) -> Event {
    let event_id = event
        .event_id
        .as_deref()
        .unwrap_or(event.entity_id.as_str())
        .to_owned();
    Event::default()
        .event(event.event_type.as_str())
        .id(event_id)
        .data(serde_json::to_string(&event).expect("public SSE envelope serializes"))
}

fn project_domain_event(event: &DomainEvent) -> Option<PublicEventEnvelope> {
    let source: Value = serde_json::from_str(&event.payload_json).ok()?;
    let event_type = public_domain_event_type(&event.event_type)?;
    let payload = match event.event_type.as_str() {
        "task.lifecycle_changed" => project_fields(
            &source,
            &[
                "task_id",
                "from_state",
                "to_state",
                "from_version",
                "to_version",
                "cause_kind",
                "cause_ref",
                "gate_evaluation_id",
                "reason_kind",
                "reason_ref",
            ],
        ),
        "task.repositories_changed" => {
            let projected = project_fields(&source, &["task_id", "task_version", "repositories"]);
            let payload: api_types::TaskRepositoriesChangedPayload =
                serde_json::from_value(projected).ok()?;
            serde_json::to_value(payload).ok()?
        }
        "task.repository_set_replanned" => project_fields(
            &source,
            &[
                "task_id",
                "previous_revision",
                "repository_set_revision",
                "repository_set_digest",
                "plan_artifact_id",
                "human_decision_request_id",
            ],
        ),
        "work_unit.repository_integration_changed" => project_fields(
            &source,
            &[
                "task_id",
                "work_unit_id",
                "repo_id",
                "repository_revision",
                "parent_integration_id",
                "integration_id",
                "outcome",
                "version",
            ],
        ),
        "task.coordination_integration_recovery_changed" => project_fields(
            &source,
            &["task_id", "recovery_id", "work_unit_id", "state"],
        ),
        "task.repository_merge_batch_changed" => project_fields(
            &source,
            &[
                "task_id",
                "repo_id",
                "repository_revision",
                "repository_merge_batch_id",
                "integration_id",
                "admission_id",
                "state",
                "batch_state",
                "version",
            ],
        ),
        "task.repository_pr_status_changed" => project_fields(
            &source,
            &[
                "task_id",
                "repo_id",
                "repository_revision",
                "repository_merge_batch_id",
                "admission_id",
                "pr_metadata_id",
                "state",
                "admission_status",
                "pr_state",
                "admitted_source_sha",
                "observed_head_sha",
                "result_classification",
                "version",
            ],
        ),
        "task.review_policy_updated" => project_fields(
            &source,
            &["task_id", "revision", "risk_class", "coverage_required"],
        ),
        "review.checkpoint_created" => project_fields(
            &source,
            &[
                "task_id",
                "repo_id",
                "checkpoint_id",
                "state",
                "reasons",
                "attempt",
            ],
        ),
        "review.checkpoint_state_changed" => project_fields(
            &source,
            &[
                "task_id",
                "repo_id",
                "checkpoint_id",
                "from_state",
                "state",
                "version",
                "blocked_code",
            ],
        ),
        "review.range_reported" => project_fields(
            &source,
            &[
                "task_id",
                "repo_id",
                "checkpoint_id",
                "range_id",
                "report_artifact_id",
                "verdict",
                "p0",
                "p1",
                "p2",
                "p3",
            ],
        ),
        "review.findings_triaged" => project_fields(
            &source,
            &[
                "task_id",
                "report_artifact_id",
                "request_id",
                "correct",
                "recheck",
                "human",
                "wait_for_evidence",
                "wait_for_design",
                "defer",
            ],
        ),
        "review.finding_resolved" => project_fields(
            &source,
            &[
                "task_id",
                "repo_id",
                "finding_id",
                "severity",
                "outcome",
                "resolution_id",
            ],
        ),
        "review.coverage_changed" => {
            project_fields(&source, &["task_id", "repo_id", "revision", "status"])
        }
        "project.plan_proposed"
        | "project.plan_applied"
        | "project.plan_dependencies_changed"
        | "project.plan_batch_authorized"
        | "project.plan_batch_updated" => json!({ "project_id": event.scope_id.as_str() }),
        "gate.created" => {
            project_fields(&source, &["gate_id", "gate_kind", "scope_kind", "scope_id"])
        }
        "gate.policy_revised" => project_fields(&source, &["gate_id", "revision", "policy_digest"]),
        "gate.evaluated" => project_fields(
            &source,
            &[
                "evaluation_id",
                "gate_id",
                "task_id",
                "policy_revision",
                "outcome",
                "input_digest",
            ],
        ),
        "execution.started"
        | "execution.completed"
        | "execution.failed"
        | "execution.cancelled"
        | "execution.stalled"
        | "validation_run.started"
        | "validation_run.completed"
        | "evidence.created"
        | "artifact.created"
        | "message.created"
        | "handoff.created"
        | "handoff.status_changed"
        | "proposal.created"
        | "proposal.withdrawn"
        | "decision.recorded" => json!({}),
        "execution.repository_results_recorded" => project_execution_repository_results(&source),
        "task.coordination_authorized" => project_fields(
            &source,
            &[
                "task_id",
                "mode",
                "authorization_version",
                "team_digest",
                "envelope_digest",
            ],
        ),
        "task.coordination_revoked" => {
            project_fields(&source, &["task_id", "authorization_version"])
        }
        "task.coordination_requested" => project_fields(
            &source,
            &[
                "task_id",
                "request_id",
                "mode",
                "authorization_version",
                "objective_digest",
            ],
        ),
        "task.coordination_turn_started" => project_fields(
            &source,
            &["task_id", "request_id", "wake_id", "execution_id"],
        ),
        "task.coordination_request_state_changed" => project_fields(
            &source,
            &[
                "task_id",
                "request_id",
                "state",
                "failure_code",
                "proposal_id",
            ],
        ),
        "task.coordination_plan_proposed"
        | "task.coordination_plan_approved"
        | "task.coordination_plan_rejected" => project_fields(
            &source,
            &[
                "task_id",
                "plan_artifact_id",
                "request_id",
                "plan_digest",
                "state",
                "proposal_id",
                "decision_id",
            ],
        ),
        "task.coordination_plan_materialized" => project_fields(
            &source,
            &[
                "task_id",
                "plan_artifact_id",
                "request_id",
                "plan_digest",
                "receipt_id",
                "work_unit_ids",
            ],
        ),
        "task.review_triaged" => project_fields(
            &source,
            &[
                "task_id",
                "review_report_artifact_id",
                "disposition",
                "review_work_unit_id",
            ],
        ),
        "task.autonomy_limits_changed" => project_fields(&source, &["task_id", "limits"]),
        "task.quality_requested" => project_fields(
            &source,
            &[
                "task_id",
                "quality_request_id",
                "category",
                "target_kind",
                "source_kind",
                "state",
                "route_id",
                "route_round",
                "route_limit",
                "requires_human_reason_code",
                "cycle_request_ids",
                "cycle_task_role_ids",
            ],
        ),
        "task.quality_request_resolved" => {
            project_fields(&source, &["task_id", "quality_request_id", "state"])
        }
        "task.intervention_recorded" => {
            project_fields(&source, &["task_id", "intervention_id", "kind"])
        }
        "task.intervention_state_changed" => project_fields(
            &source,
            &["task_id", "intervention_id", "state", "failure_code"],
        ),
        "validation_check_request.queued"
        | "validation_check_request.completed"
        | "validation_check_request.cancelled"
        | "validation_check_request.failed_to_start"
        | "task.validation_check_requested"
        | "task.validation_check_completed" => project_validation_check(&source, &event.event_type),
        "validation_comparison.recorded" | "task.validation_comparison_recorded" => project_fields(
            event_details(&source),
            &["task_id", "check_request_id", "candidate_run_id"],
        ),
        "task.human_decision_requested" => project_fields(
            &source,
            &[
                "task_id",
                "decision_id",
                "source_kind",
                "source_id",
                "authorization_version",
                "max_authority_effect",
                "resumes_request_id",
                "state",
            ],
        ),
        "task.human_decision_answered" => project_fields(
            &source,
            &[
                "task_id",
                "decision_id",
                "answered_option_id",
                "authority_effect",
                "state",
                "resumes_request_id",
            ],
        ),
        "task.human_decision_closed" => {
            project_fields(&source, &["task_id", "decision_id", "state"])
        }
        "task.pr_feedback_ingested" => project_fields(
            &source,
            &[
                "task_id",
                "feedback_item_id",
                "admission_id",
                "repo_id",
                "body_digest",
                "trust_class",
                "head_state",
            ],
        ),
        "task.pr_feedback_triaged" => project_fields(
            &source,
            &[
                "task_id",
                "request_id",
                "admission_id",
                "repo_id",
                "repository_merge_batch_id",
                "set_digest",
            ],
        ),
        "task.work_unit_fallback" => project_fields(
            &source,
            &[
                "task_id",
                "work_unit_id",
                "origin_execution_id",
                "receipt_id",
                "task_role_id",
                "from_actor_id",
                "to_actor_id",
                "candidate_agent_id",
                "chain_index",
                "cost_class",
                "work_unit_version",
                "authorization_version",
                "envelope_digest",
                "route_attempts_digest",
                "outcome",
                "reason",
                "chain_length",
            ],
        ),
        "micro_fix.bounds_exceeded" => project_fields(
            &source,
            &[
                "task_id",
                "micro_fix_receipt_id",
                "work_unit_id",
                "result_commit_sha",
                "bounds_violation",
            ],
        ),
        "task.coordinator_replan_proposed" => project_fields(
            &source,
            &[
                "task_id",
                "coordinator_replan_id",
                "ordinal",
                "plan_request_id",
                "authorization_version",
                "envelope_digest",
            ],
        ),
        "task.pr_rework_superseded" => project_fields(
            &source,
            &[
                "task_id",
                "supersession_id",
                "request_id",
                "task_merge_operation_id",
                "admission_id",
                "repo_id",
                "repository_merge_batch_id",
                "provider_pr_id",
                "superseded_head_sha",
                "triage_set_digest",
            ],
        ),
        "task.pr_rework_resumed" => project_fields(
            &source,
            &[
                "task_id",
                "supersession_id",
                "request_id",
                "admission_id",
                "repo_id",
                "repository_merge_batch_id",
                "state",
                "readmission_merge_operation_id",
            ],
        ),
        "task.pr_rework_converged" => project_fields(
            &source,
            &[
                "task_id",
                "supersession_id",
                "admission_id",
                "repo_id",
                "repository_merge_batch_id",
                "outcome",
                "decision_id",
            ],
        ),
        "task.pr_followup_proposed" => project_fields(
            &source,
            &[
                "task_id",
                "disposition_id",
                "human_decision_id",
                "followup_task_id",
                "admission_id",
                "repo_id",
                "state",
            ],
        ),
        "pr.external_action_created"
        | "pr.external_action_approved"
        | "pr.external_action_running"
        | "pr.external_action_outcome_unknown" => project_fields(
            &source,
            &[
                "task_id",
                "action_id",
                "admission_id",
                "repo_id",
                "repository_merge_batch_id",
                "state",
            ],
        ),
        "pr.external_action_rejected"
        | "pr.external_action_succeeded"
        | "pr.external_action_failed"
        | "pr.external_action_reconciliation_required"
        | "pr.external_action_abandoned" => project_fields(
            &source,
            &[
                "task_id",
                "action_id",
                "admission_id",
                "repo_id",
                "repository_merge_batch_id",
                "state",
            ],
        ),
        // In particular, legacy Review-row events are not current Review
        // authority and never enter the public stream.
        _ => return None,
    };

    Some(PublicEventEnvelope {
        event_type,
        entity_id: event.entity_id.clone(),
        timestamp: event.created_at.clone(),
        event_id: Some(event.id.clone()),
        sequence: Some(u64::try_from(event.sequence).ok()?),
        entity_type: Some(event.entity_type.clone()),
        scope_type: Some(event.scope_type.clone()),
        scope_id: Some(event.scope_id.clone()),
        payload: Some(payload),
    })
}

async fn public_event_is_visible(
    db: &SqliteDb,
    user_id: &str,
    is_admin: bool,
    event: &PublicEventEnvelope,
) -> bool {
    match event.event_type {
        PublicEventType::EventsResyncRequired => true,
        PublicEventType::OperationsStatusChanged => is_admin,
        _ => match (event.scope_type.as_deref(), event.scope_id.as_deref()) {
            (Some("project"), Some(project_id)) => {
                project_is_visible(db, project_id, user_id).await
            }
            (Some("user"), Some(recipient_id)) => recipient_id == user_id,
            (Some("task"), Some(task_id)) => {
                let Ok(Some(task)) = TaskRepo::get_by_id(db, task_id, false).await else {
                    return false;
                };
                project_is_visible(db, &task.project_id, user_id).await
            }
            _ => false,
        },
    }
}

async fn project_is_visible(db: &SqliteDb, project_id: &str, user_id: &str) -> bool {
    let Ok(Some(project)) = ProjectRepo::get_by_id(db, project_id).await else {
        return false;
    };
    if project.owner_id.is_none() {
        return true;
    }
    matches!(
        ProjectMemberRepo::get_member(db, project_id, user_id).await,
        Ok(Some(_))
    )
}

fn public_domain_event_type(event_type: &str) -> Option<PublicEventType> {
    Some(match event_type {
        "task.lifecycle_changed" => PublicEventType::TaskLifecycleChanged,
        "task.repositories_changed" => PublicEventType::TaskRepositoriesChanged,
        "task.repository_set_replanned" => PublicEventType::TaskRepositorySetReplanned,
        "work_unit.repository_integration_changed" => {
            PublicEventType::WorkUnitRepositoryIntegrationChanged
        }
        "task.repository_merge_batch_changed" => PublicEventType::TaskRepositoryMergeBatchChanged,
        "task.repository_pr_status_changed" => PublicEventType::TaskRepositoryPrStatusChanged,
        "task.review_policy_updated" => PublicEventType::TaskReviewPolicyUpdated,
        "review.checkpoint_created" => PublicEventType::ReviewCheckpointCreated,
        "review.checkpoint_state_changed" => PublicEventType::ReviewCheckpointStateChanged,
        "review.range_reported" => PublicEventType::ReviewRangeReported,
        "review.findings_triaged" => PublicEventType::ReviewFindingsTriaged,
        "review.finding_resolved" => PublicEventType::ReviewFindingResolved,
        "review.coverage_changed" => PublicEventType::ReviewCoverageChanged,
        "gate.created" => PublicEventType::GateCreated,
        "gate.policy_revised" => PublicEventType::GatePolicyRevised,
        "gate.evaluated" => PublicEventType::GateEvaluated,
        "execution.started" => PublicEventType::ExecutionStarted,
        "execution.completed" => PublicEventType::ExecutionCompleted,
        "execution.failed" => PublicEventType::ExecutionFailed,
        "execution.cancelled" => PublicEventType::ExecutionCancelled,
        "execution.repository_results_recorded" => {
            PublicEventType::ExecutionRepositoryResultsRecorded
        }
        "execution.stalled" => PublicEventType::ExecutionStalled,
        "validation_run.started" => PublicEventType::ValidationRunStarted,
        "validation_run.completed" => PublicEventType::ValidationRunCompleted,
        "evidence.created" => PublicEventType::EvidenceCreated,
        "artifact.created" => PublicEventType::ArtifactCreated,
        "message.created" => PublicEventType::MessageCreated,
        "handoff.created" => PublicEventType::HandoffCreated,
        "handoff.status_changed" => PublicEventType::HandoffStatusChanged,
        "proposal.created" => PublicEventType::ProposalCreated,
        "proposal.withdrawn" => PublicEventType::ProposalWithdrawn,
        "decision.recorded" => PublicEventType::DecisionRecorded,
        "project.plan_proposed"
        | "project.plan_applied"
        | "project.plan_dependencies_changed"
        | "project.plan_batch_authorized"
        | "project.plan_batch_updated" => PublicEventType::ProjectPlanChanged,
        "task.coordination_integration_recovery_changed" => {
            PublicEventType::TaskCoordinationIntegrationRecoveryChanged
        }
        "task.coordination_authorized" => PublicEventType::TaskCoordinationAuthorized,
        "task.coordination_revoked" => PublicEventType::TaskCoordinationRevoked,
        "task.coordination_requested" => PublicEventType::TaskCoordinationRequested,
        "task.coordination_turn_started" => PublicEventType::TaskCoordinationTurnStarted,
        "task.coordination_request_state_changed" => {
            PublicEventType::TaskCoordinationRequestStateChanged
        }
        "task.coordination_plan_proposed" => PublicEventType::TaskCoordinationPlanProposed,
        "task.coordination_plan_approved" => PublicEventType::TaskCoordinationPlanApproved,
        "task.coordination_plan_rejected" => PublicEventType::TaskCoordinationPlanRejected,
        "task.coordination_plan_materialized" => PublicEventType::TaskCoordinationPlanMaterialized,
        "task.review_triaged" => PublicEventType::TaskReviewTriaged,
        "task.autonomy_limits_changed" => PublicEventType::TaskAutonomyLimitsChanged,
        "task.quality_requested" => PublicEventType::TaskQualityRequested,
        "task.quality_request_resolved" => PublicEventType::TaskQualityRequestResolved,
        "task.intervention_recorded" => PublicEventType::TaskInterventionRecorded,
        "task.intervention_state_changed" => PublicEventType::TaskInterventionStateChanged,
        "validation_check_request.queued" | "task.validation_check_requested" => {
            PublicEventType::TaskValidationCheckRequested
        }
        "validation_check_request.completed"
        | "validation_check_request.cancelled"
        | "validation_check_request.failed_to_start"
        | "task.validation_check_completed" => PublicEventType::TaskValidationCheckCompleted,
        "validation_comparison.recorded" | "task.validation_comparison_recorded" => {
            PublicEventType::TaskValidationComparisonRecorded
        }
        "task.human_decision_requested" => PublicEventType::TaskHumanDecisionRequested,
        "task.human_decision_answered" => PublicEventType::TaskHumanDecisionAnswered,
        "task.human_decision_closed" => PublicEventType::TaskHumanDecisionClosed,
        "task.pr_feedback_ingested" => PublicEventType::TaskPrFeedbackIngested,
        "task.pr_feedback_triaged" => PublicEventType::TaskPrFeedbackTriaged,
        "task.work_unit_fallback" => PublicEventType::TaskWorkUnitFallback,
        "micro_fix.bounds_exceeded" => PublicEventType::TaskMicroFixBoundsExceeded,
        "task.coordinator_replan_proposed" => PublicEventType::TaskCoordinatorReplanProposed,
        "task.pr_rework_superseded" => PublicEventType::TaskPrReworkSuperseded,
        "task.pr_rework_resumed" => PublicEventType::TaskPrReworkResumed,
        "task.pr_rework_converged" => PublicEventType::TaskPrReworkConverged,
        "task.pr_followup_proposed" => PublicEventType::TaskPrFollowupProposed,
        "pr.external_action_created"
        | "pr.external_action_approved"
        | "pr.external_action_running"
        | "pr.external_action_outcome_unknown" => PublicEventType::TaskPrActionRequested,
        "pr.external_action_rejected"
        | "pr.external_action_succeeded"
        | "pr.external_action_failed"
        | "pr.external_action_reconciliation_required"
        | "pr.external_action_abandoned" => PublicEventType::TaskPrActionCompleted,
        _ => return None,
    })
}

/// Validation events wrap their facts in `details`; direct payloads are
/// accepted as-is.
fn event_details(source: &Value) -> &Value {
    source
        .get("details")
        .filter(|value| value.is_object())
        .unwrap_or(source)
}

/// Ids, digests and states only: never commands, output tails or commit
/// bodies. The queued event carries no `state`, so it is derived from the
/// durable event name.
fn project_validation_check(source: &Value, event_type: &str) -> Value {
    let mut projected = project_fields(
        event_details(source),
        &[
            "check_request_id",
            "task_id",
            "check_key",
            "definition_digest",
            "trigger",
            "subject_kind",
            "subject_id",
            "subject_version",
            "repo_id",
            "workspace_id",
            "baseline",
            "state",
            "candidate_run_id",
            "failure_code",
        ],
    );
    if let Some(object) = projected.as_object_mut() {
        if !object.contains_key("state") && event_type == "validation_check_request.queued" {
            object.insert("state".to_owned(), json!("queued"));
        }
    }
    projected
}

fn project_fields(source: &Value, fields: &[&str]) -> Value {
    let mut projected = Map::new();
    for field in fields {
        if let Some(value) = source.get(*field) {
            projected.insert((*field).to_owned(), value.clone());
        }
    }
    Value::Object(projected)
}

fn project_execution_repository_results(source: &Value) -> Value {
    let repository_results = source
        .get("repository_results")
        .and_then(Value::as_array)
        .map(|results| {
            results
                .iter()
                .map(|result| {
                    project_fields(
                        result,
                        &[
                            "repo_id",
                            "workspace_id",
                            "before_sha",
                            "after_sha",
                            "snapshot_digest",
                        ],
                    )
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "task_id": source.get("task_id"),
        "execution_id": source.get("execution_id"),
        "repository_results": repository_results,
    })
}

fn project_runtime_hint(event: &events::ForgeEvent) -> Option<PublicEventEnvelope> {
    // These in-process events have no durable DomainEvent receipt. Keep their
    // public payload to identifiers and status fields; never serialize the
    // internal EventContext wholesale.
    let (event_type, payload) = match (event.event_type.as_str(), &event.context) {
        (
            events::TASK_REPOSITORIES_CHANGED_EVENT,
            events::EventContext::TaskRepositoriesChanged {
                task_id,
                task_version,
                repositories,
            },
        ) => (
            PublicEventType::TaskRepositoriesChanged,
            serde_json::to_value(api_types::TaskRepositoriesChangedPayload {
                task_id: task_id.clone(),
                task_version: *task_version,
                repositories: repositories.clone(),
            })
            .ok()?,
        ),
        ("project.created", events::EventContext::ProjectCreated { .. }) => {
            (PublicEventType::ProjectCreated, json!({}))
        }
        ("project.updated", events::EventContext::ProjectUpdated {}) => {
            (PublicEventType::ProjectUpdated, json!({}))
        }
        ("project.deleted", events::EventContext::ProjectDeleted { .. }) => {
            (PublicEventType::ProjectDeleted, json!({}))
        }
        ("project.paused", events::EventContext::ProjectPaused { .. }) => {
            (PublicEventType::ProjectPaused, json!({}))
        }
        ("project.resumed", events::EventContext::ProjectResumed {}) => {
            (PublicEventType::ProjectResumed, json!({}))
        }
        (
            "project_hook.run_changed",
            events::EventContext::ProjectHookRunChanged {
                project_id,
                run_id,
                status,
                ..
            },
        ) => (
            PublicEventType::ProjectHookRunChanged,
            json!({"project_id": project_id, "run_id": run_id, "status": status}),
        ),
        (
            "notification.created",
            events::EventContext::NotificationCreated {
                notification_id,
                project_id,
                task_id,
                ..
            },
        ) => (
            PublicEventType::NotificationCreated,
            json!({"notification_id": notification_id, "project_id": project_id, "task_id": task_id}),
        ),
        (
            "operations.status_changed",
            events::EventContext::OperationsStatusChanged { trigger },
        ) => (
            PublicEventType::OperationsStatusChanged,
            json!({"trigger": trigger}),
        ),
        ("events.resync_required", _) => (
            PublicEventType::EventsResyncRequired,
            json!({"reason": "internal_resync_signal"}),
        ),
        _ => return None,
    };

    let (scope_type, scope_id) = match &event.context {
        events::EventContext::ProjectCreated { .. }
        | events::EventContext::ProjectUpdated {}
        | events::EventContext::ProjectPaused { .. }
        | events::EventContext::ProjectResumed {} => {
            (Some("project".to_owned()), Some(event.entity_id.clone()))
        }
        events::EventContext::ProjectDeleted {
            recipient_user_id, ..
        } => {
            // Recipients were snapshotted before deletion. Do not consult the
            // removed Project or expose the recipient snapshot in the payload.
            (Some("user".to_owned()), Some(recipient_user_id.clone()))
        }
        events::EventContext::ProjectHookRunChanged { project_id, .. } => {
            (Some("project".to_owned()), Some(project_id.clone()))
        }
        events::EventContext::TaskRepositoriesChanged { task_id, .. } => {
            (Some("task".to_owned()), Some(task_id.clone()))
        }
        events::EventContext::NotificationCreated { project_id, .. } => {
            (Some("project".to_owned()), Some(project_id.clone()))
        }
        _ => (None, None),
    };

    Some(PublicEventEnvelope {
        event_type,
        entity_id: event.entity_id.clone(),
        timestamp: event.timestamp.clone(),
        event_id: None,
        sequence: None,
        entity_type: None,
        scope_type,
        scope_id,
        payload: Some(payload),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn domain_event(event_type: &str, payload: &str) -> DomainEvent {
        DomainEvent {
            sequence: 12,
            id: "event-12".into(),
            event_type: event_type.into(),
            entity_type: "task".into(),
            entity_id: "task-1".into(),
            actor_type: "human".into(),
            actor_id: Some("human-1".into()),
            scope_type: "task".into(),
            scope_id: "task-1".into(),
            correlation_id: "corr-1".into(),
            causation_id: None,
            causation_depth: 1,
            dedupe_key: None,
            payload_json: payload.into(),
            created_at: "2026-10-10T12:00:00Z".into(),
        }
    }

    #[test]
    fn lifecycle_event_is_exact_and_excludes_unapproved_payload_fields() {
        let event = domain_event(
            "task.lifecycle_changed",
            r#"{"task_id":"task-1","from_state":"ready","to_state":"active","from_version":2,"to_version":3,"cause_kind":"actor","prompt":"private"}"#,
        );
        let projected = project_domain_event(&event).expect("target lifecycle event");
        assert_eq!(projected.event_type, PublicEventType::TaskLifecycleChanged);
        assert_eq!(projected.payload.as_ref().unwrap()["to_state"], "active");
        assert!(projected.payload.as_ref().unwrap().get("prompt").is_none());
    }

    #[test]
    fn multirepo_execution_results_event_exposes_repo_results_without_paths() {
        let event = domain_event(
            "execution.repository_results_recorded",
            r#"{"task_id":"task-1","execution_id":"execution-1","repository_results":[{"repo_id":"repo-a","workspace_id":"workspace-a","before_sha":"base-a","after_sha":"head-a","snapshot_digest":"digest-a","worktree_path":"/private/a","token":"secret"}],"worktree_path":"/private"}"#,
        );
        let projected = project_domain_event(&event).expect("repository result event");
        assert_eq!(
            projected.event_type,
            PublicEventType::ExecutionRepositoryResultsRecorded
        );
        let payload = projected.payload.expect("payload");
        assert_eq!(payload["task_id"], "task-1");
        assert_eq!(payload["execution_id"], "execution-1");
        assert_eq!(payload["repository_results"][0]["repo_id"], "repo-a");
        assert_eq!(payload["repository_results"][0]["after_sha"], "head-a");
        assert!(payload["repository_results"][0]
            .get("worktree_path")
            .is_none());
        assert!(payload.get("worktree_path").is_none());
        assert!(payload["repository_results"][0].get("token").is_none());
    }

    #[test]
    fn multirepo_lifecycle_single_repo_task_response_and_sse_regression() {
        let legacy_repository: api_types::TaskRepositoryResponse = serde_json::from_value(json!({
            "repo_id": "repo-legacy",
            "role": "primary",
            "position": 0,
            "merge": null,
            "pull_request": null
        }))
        .expect("legacy single-repo payload remains readable");
        assert_eq!(
            legacy_repository.change_state,
            api_types::TaskRepositoryChangeState::Pending
        );
        assert!(legacy_repository.integration.is_none());

        let repositories_changed = domain_event(
            "task.repositories_changed",
            r#"{"task_id":"task-legacy","task_version":2,"repositories":[{"repo_id":"repo-legacy","role":"primary"}],"token":"secret"}"#,
        );
        let projected = project_domain_event(&repositories_changed)
            .expect("legacy repository-scope event remains public");
        assert_eq!(
            projected.event_type,
            PublicEventType::TaskRepositoriesChanged
        );
        let payload = projected.payload.expect("repository-scope payload");
        assert_eq!(payload["repositories"][0]["repo_id"], "repo-legacy");
        assert!(payload.get("token").is_none());

        let replanned = domain_event(
            "task.repository_set_replanned",
            r#"{"task_id":"task-1","previous_revision":1,"repository_set_revision":2,"repository_set_digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","plan_artifact_id":"artifact-1","human_decision_request_id":"decision-1","provider_body":"private"}"#,
        );
        let projected =
            project_domain_event(&replanned).expect("repository replan event is public");
        assert_eq!(
            projected.event_type,
            PublicEventType::TaskRepositorySetReplanned
        );
        let payload = projected.payload.expect("repository replan payload");
        assert_eq!(payload["repository_set_revision"], 2);
        assert_eq!(payload["human_decision_request_id"], "decision-1");
        assert!(payload.get("provider_body").is_none());

        let event = domain_event(
            "work_unit.repository_integration_changed",
            r#"{"task_id":"task-1","work_unit_id":"wu-1","repo_id":"repo-1","repository_revision":2,"parent_integration_id":"parent-1","integration_id":"child-1","outcome":"success","version":2,"token":"secret","worktree_path":"private"}"#,
        );
        let projected = project_domain_event(&event).expect("repo integration event is public");
        assert_eq!(
            projected.event_type,
            PublicEventType::WorkUnitRepositoryIntegrationChanged
        );
        let payload = projected.payload.expect("payload");
        assert_eq!(payload["repo_id"], "repo-1");
        assert_eq!(payload["integration_id"], "child-1");
        assert!(payload.get("token").is_none());
        assert!(payload.get("worktree_path").is_none());

        let batch = domain_event(
            "task.repository_merge_batch_changed",
            r#"{"task_id":"task-1","repo_id":"repo-2","repository_revision":3,"repository_merge_batch_id":"batch-1","state":"open","version":2,"token":"secret"}"#,
        );
        let projected = project_domain_event(&batch).expect("repository batch event is public");
        assert_eq!(
            projected.event_type,
            PublicEventType::TaskRepositoryMergeBatchChanged
        );
        let payload = projected.payload.expect("batch payload");
        assert_eq!(payload["repo_id"], "repo-2");
        assert_eq!(payload["repository_merge_batch_id"], "batch-1");
        assert!(payload.get("token").is_none());

        let pr = domain_event(
            "task.repository_pr_status_changed",
            r#"{"task_id":"task-1","repo_id":"repo-2","repository_revision":3,"repository_merge_batch_id":"batch-1","admission_id":"admission-2","pr_metadata_id":"metadata-2","state":"open","version":1}"#,
        );
        let projected = project_domain_event(&pr).expect("repository PR status event is public");
        assert_eq!(
            projected.event_type,
            PublicEventType::TaskRepositoryPrStatusChanged
        );
        let payload = projected.payload.expect("PR status payload");
        assert_eq!(payload["repo_id"], "repo-2");
        assert_eq!(payload["admission_id"], "admission-2");
    }

    #[test]
    fn coordination_plan_event_projection_excludes_content_and_prompts() {
        let event = domain_event(
            "task.coordination_plan_proposed",
            r#"{"task_id":"task-1","plan_artifact_id":"artifact-1","request_id":"request-1","plan_digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","state":"proposed","proposal_id":"proposal-1","objective":"private objective","content":"private plan"}"#,
        );
        let projected = project_domain_event(&event).expect("coordination plan event");
        assert_eq!(
            projected.event_type,
            PublicEventType::TaskCoordinationPlanProposed
        );
        let payload = projected.payload.expect("payload");
        assert_eq!(payload["plan_artifact_id"], "artifact-1");
        assert!(payload.get("content").is_none());
        assert!(payload.get("objective").is_none());
    }

    #[test]
    fn pr_feedback_and_action_events_project_only_safe_facts() {
        let action = domain_event(
            "pr.external_action_created",
            r#"{"task_id":"task-1","action_id":"action-1","admission_id":"admission-1","repo_id":"repo-1","repository_merge_batch_id":"batch-1","state":"proposed","body":"provider text","token":"secret"}"#,
        );
        let projected = project_domain_event(&action).expect("PR action event is public");
        assert_eq!(projected.event_type, PublicEventType::TaskPrActionRequested);
        let payload = projected.payload.expect("action payload");
        assert_eq!(payload["action_id"], "action-1");
        assert_eq!(payload["repo_id"], "repo-1");
        assert_eq!(payload["repository_merge_batch_id"], "batch-1");
        assert_eq!(payload["state"], "proposed");
        assert!(payload.get("body").is_none());
        assert!(payload.get("token").is_none());

        let triage = domain_event(
            "task.pr_feedback_triaged",
            r#"{"task_id":"task-1","request_id":"request-1","admission_id":"admission-1","repo_id":"repo-1","repository_merge_batch_id":"batch-1","set_digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","rationale":"private rationale","body":"provider text"}"#,
        );
        let projected = project_domain_event(&triage).expect("PR triage event is public");
        assert_eq!(projected.event_type, PublicEventType::TaskPrFeedbackTriaged);
        let payload = projected.payload.expect("triage payload");
        assert_eq!(payload["set_digest"], json!("a".repeat(64)));
        assert_eq!(payload["repo_id"], "repo-1");
        assert_eq!(payload["repository_merge_batch_id"], "batch-1");
        assert!(payload.get("rationale").is_none());
        assert!(payload.get("body").is_none());
    }

    #[test]
    fn phase_three_events_use_public_names_and_project_only_allowlisted_fields() {
        let fallback = domain_event(
            "task.work_unit_fallback",
            r#"{"task_id":"task-1","work_unit_id":"work-unit-1","origin_execution_id":"execution-1","receipt_id":"receipt-1","task_role_id":"role-1","from_actor_id":"agent-old","to_actor_id":"agent-new","candidate_agent_id":"agent-new","chain_index":0,"cost_class":"economy","work_unit_version":3,"authorization_version":4,"envelope_digest":"digest-envelope","route_attempts_digest":"digest-route","outcome":"reassigned","reason":"executor_unavailable","chain_length":2,"path":"private/path","prompt":"private prompt","token":"secret"}"#,
        );
        let projected = project_domain_event(&fallback).expect("fallback event is public");
        assert_eq!(projected.event_type, PublicEventType::TaskWorkUnitFallback);
        let payload = projected.payload.expect("fallback payload");
        assert_eq!(payload["receipt_id"], "receipt-1");
        assert_eq!(payload["cost_class"], "economy");
        assert!(payload.get("path").is_none());
        assert!(payload.get("prompt").is_none());
        assert!(payload.get("token").is_none());

        let micro_fix = domain_event(
            "micro_fix.bounds_exceeded",
            r#"{"task_id":"task-1","micro_fix_receipt_id":"micro-fix-1","work_unit_id":"work-unit-2","result_commit_sha":"commit-1","bounds_violation":"too_many_lines","declared_paths":["private/path"],"body":"private"}"#,
        );
        let projected = project_domain_event(&micro_fix).expect("micro-fix event is public");
        assert_eq!(
            projected.event_type,
            PublicEventType::TaskMicroFixBoundsExceeded
        );
        let payload = projected.payload.expect("micro-fix payload");
        assert_eq!(payload["micro_fix_receipt_id"], "micro-fix-1");
        assert!(payload.get("declared_paths").is_none());
        assert!(payload.get("body").is_none());

        let replan = domain_event(
            "task.coordinator_replan_proposed",
            r#"{"task_id":"task-1","coordinator_replan_id":"replan-1","ordinal":1,"plan_request_id":"plan-request-1","authorization_version":4,"envelope_digest":"digest-envelope","reason":"private plan rationale"}"#,
        );
        let projected = project_domain_event(&replan).expect("replan event is public");
        assert_eq!(
            projected.event_type,
            PublicEventType::TaskCoordinatorReplanProposed
        );
        let payload = projected.payload.expect("replan payload");
        assert_eq!(payload["coordinator_replan_id"], "replan-1");
        assert!(payload.get("reason").is_none());
    }

    #[test]
    fn project_plan_event_projection_exposes_only_project_id() {
        let mut event = domain_event(
            "project.plan_proposed",
            r#"{"project_id":"project-1","excerpt":"private source","instructions":"private instructions"}"#,
        );
        event.entity_type = "project_plan".to_owned();
        event.entity_id = "proposal-1".to_owned();
        event.scope_type = "project".to_owned();
        event.scope_id = "project-1".to_owned();

        let projected = project_domain_event(&event).expect("Project plan event is public");
        assert_eq!(projected.event_type, PublicEventType::ProjectPlanChanged);
        assert_eq!(projected.entity_id, "proposal-1");
        assert_eq!(projected.payload, Some(json!({"project_id":"project-1"})));
        let encoded = serde_json::to_string(&projected).expect("event serializes");
        assert!(!encoded.contains("private source"));
        assert!(!encoded.contains("private instructions"));
    }

    #[test]
    fn quality_route_event_exposes_safe_cycle_evidence_without_reason_text() {
        let event = domain_event(
            "task.quality_requested",
            r#"{"task_id":"task-1","quality_request_id":"quality-3","category":"specialist","target_kind":"specialist","source_kind":"review_report","state":"requires_human","route_id":"review_line:line-1","route_round":3,"route_limit":4,"requires_human_reason_code":"coordination.quality_route_ping_pong","requires_human_reason":"private free-form detail","cycle_request_ids":["quality-1","quality-2","quality-3"],"cycle_task_role_ids":["role-a","role-b","role-a"],"summary":"private summary"}"#,
        );
        let projected = project_domain_event(&event).expect("quality route event");
        let payload = projected.payload.expect("payload");
        assert_eq!(payload["state"], "requires_human");
        assert_eq!(payload["route_round"], 3);
        assert_eq!(payload["route_limit"], 4);
        assert_eq!(
            payload["requires_human_reason_code"],
            "coordination.quality_route_ping_pong"
        );
        assert_eq!(payload["cycle_request_ids"][0], "quality-1");
        assert_eq!(payload["cycle_task_role_ids"][1], "role-b");
        assert!(payload.get("requires_human_reason").is_none());
        assert!(payload.get("summary").is_none());
    }

    #[test]
    fn review_triage_event_omits_private_coordinator_brief() {
        let event = domain_event(
            "task.review_triaged",
            r#"{"task_id":"task-1","review_report_artifact_id":"report-1","disposition":"recheck","review_work_unit_id":"review-2","rationale":"private evaluation","instructions":"private brief"}"#,
        );
        let projected = project_domain_event(&event).expect("triage event is public");
        assert_eq!(projected.event_type, PublicEventType::TaskReviewTriaged);
        let payload = projected.payload.unwrap();
        assert_eq!(payload["disposition"], "recheck");
        assert_eq!(payload["review_work_unit_id"], "review-2");
        assert!(payload.get("rationale").is_none());
        assert!(payload.get("instructions").is_none());
    }

    #[test]
    fn legacy_review_and_agent_chat_events_are_not_public() {
        assert!(project_domain_event(&domain_event("review.status_changed", "{}")).is_none());
        assert!(project_domain_event(&domain_event("agent_chat.message_created", "{}")).is_none());
        assert!(project_domain_event(&domain_event("execution.recovery_admitted", "{}")).is_none());
    }

    #[test]
    fn runtime_task_status_hint_is_not_public() {
        let task_status = events::ForgeEvent {
            event_type: "task.status_changed".to_owned(),
            entity_id: "task-1".to_owned(),
            timestamp: "2026-10-10T12:00:00Z".to_owned(),
            context: events::EventContext::TaskUpdated {
                project_id: "project-1".to_owned(),
            },
        };
        assert!(project_runtime_hint(&task_status).is_none());
    }

    #[test]
    fn project_hook_hint_contains_only_its_public_identifiers_and_status() {
        let event = events::ForgeEvent {
            event_type: "project_hook.run_changed".to_owned(),
            entity_id: "run-1".to_owned(),
            timestamp: "2026-10-10T12:00:00Z".to_owned(),
            context: events::EventContext::ProjectHookRunChanged {
                project_id: "project-1".to_owned(),
                run_id: "run-1".to_owned(),
                rule_id: "rule-1".to_owned(),
                trigger_type: "task_created".to_owned(),
                dedupe_key: "private-dedupe-key".to_owned(),
                status: "succeeded".to_owned(),
                source_task_id: Some("task-1".to_owned()),
                automation_task_id: Some("automation-task".to_owned()),
                execution_id: Some("execution-1".to_owned()),
                agent_id: Some("agent-1".to_owned()),
                reason: Some("private diagnostic".to_owned()),
            },
        };
        let projected = project_runtime_hint(&event).expect("target Project Hook event");
        assert_eq!(projected.event_type, PublicEventType::ProjectHookRunChanged);
        let payload = projected.payload.expect("public payload");
        assert_eq!(
            payload,
            json!({"project_id":"project-1","run_id":"run-1","status":"succeeded"})
        );
    }

    #[tokio::test]
    async fn public_project_and_task_events_are_filtered_by_user_visibility() {
        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("in-memory database");
        db::run_migrations(&pool).await.expect("migrations");
        let db = SqliteDb::new(pool);
        let now = db::now_rfc3339();
        db::UserRepo::create_user(
            &db,
            &db::User {
                id: "owner-a".to_owned(),
                email: "owner-a@example.invalid".to_owned(),
                password_hash: "unused".to_owned(),
                display_name: None,
                is_admin: false,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("seed Project owner");
        db::ProjectRepo::create(
            &db,
            db::CreateProject {
                id: "private-project".to_owned(),
                name: "Private".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: Some("owner-a".to_owned()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("create private Project");
        db::TaskRepo::create(
            &db,
            db::CreateTask {
                repositories: Vec::new(),
                id: "private-task".to_owned(),
                project_id: "private-project".to_owned(),
                repo_id: None,
                parent_task_id: None,
                title: "Private Task".to_owned(),
                description: None,
                lifecycle_state: db::TaskLifecycleState::Ready,
                is_automation: false,
                priority: 0,
                subtask_order: None,
                merge_config: None,
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("create private Task");

        let project_event = PublicEventEnvelope {
            event_type: PublicEventType::ProjectUpdated,
            entity_id: "private-project".to_owned(),
            timestamp: "2026-10-11T00:00:00Z".to_owned(),
            event_id: None,
            sequence: None,
            entity_type: None,
            scope_type: Some("project".to_owned()),
            scope_id: Some("private-project".to_owned()),
            payload: Some(json!({})),
        };
        let task_event = PublicEventEnvelope {
            event_type: PublicEventType::TaskLifecycleChanged,
            entity_id: "private-task".to_owned(),
            timestamp: "2026-10-11T00:00:00Z".to_owned(),
            event_id: None,
            sequence: None,
            entity_type: Some("task".to_owned()),
            scope_type: Some("task".to_owned()),
            scope_id: Some("private-task".to_owned()),
            payload: Some(json!({})),
        };
        assert!(public_event_is_visible(&db, "owner-a", false, &project_event).await);
        assert!(!public_event_is_visible(&db, "owner-b", false, &project_event).await);
        assert!(public_event_is_visible(&db, "owner-a", false, &task_event).await);
        assert!(!public_event_is_visible(&db, "owner-b", false, &task_event).await);
    }

    #[tokio::test]
    async fn project_deleted_hints_are_scoped_to_each_snapshotted_recipient() {
        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("in-memory database");
        db::run_migrations(&pool).await.expect("migrations");
        let db = SqliteDb::new(pool);
        let hint = events::ForgeEvent {
            event_type: "project.deleted".to_owned(),
            entity_id: "deleted-private-project".to_owned(),
            timestamp: "2026-10-11T00:00:00Z".to_owned(),
            context: events::EventContext::ProjectDeleted {
                actor_user_id: "owner-a".to_owned(),
                recipient_user_id: "owner-a".to_owned(),
            },
        };
        let public_event = project_runtime_hint(&hint).expect("allowlisted Project deletion hint");
        assert_eq!(public_event.scope_type.as_deref(), Some("user"));
        assert_eq!(public_event.scope_id.as_deref(), Some("owner-a"));
        assert_eq!(public_event.payload, Some(json!({})));
        assert!(public_event_is_visible(&db, "owner-a", false, &public_event).await);

        let member_hint = events::ForgeEvent {
            context: events::EventContext::ProjectDeleted {
                actor_user_id: "owner-a".to_owned(),
                recipient_user_id: "member-b".to_owned(),
            },
            ..hint
        };
        let member_event =
            project_runtime_hint(&member_hint).expect("snapshotted Project member hint");
        assert_eq!(member_event.scope_id.as_deref(), Some("member-b"));
        assert!(public_event_is_visible(&db, "member-b", false, &member_event).await);
        assert!(!public_event_is_visible(&db, "outsider-c", false, &member_event).await);
    }
    #[test]
    fn integration_recovery_event_projects_only_bounded_progress_fields() {
        let event = domain_event(
            "task.coordination_integration_recovery_changed",
            r#"{"task_id":"task-1","recovery_id":"recovery-1","work_unit_id":"work-1","state":"reviewing","instructions":"private","token":"secret","worktree_path":"private"}"#,
        );
        let projected = project_domain_event(&event).expect("recovery event is public");
        assert_eq!(
            projected.event_type,
            PublicEventType::TaskCoordinationIntegrationRecoveryChanged
        );
        let payload = projected.payload.unwrap();
        assert_eq!(payload["state"], "reviewing");
        assert_eq!(payload.as_object().unwrap().len(), 4);
        assert!(payload.get("token").is_none());
        assert!(payload.get("instructions").is_none());
        assert!(payload.get("worktree_path").is_none());
    }
}
