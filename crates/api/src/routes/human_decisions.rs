//! Structured human decisions raised by the coordinator (plan
//! coordinator-verification-and-pr-loop, phase 1).
//!
//! Answering is a human-only REST operation: the answering user is always the
//! authenticated user, authority follows the chosen option's `authority_effect`
//! (enforced by `HumanDecisionService`), and no MCP tool answers a decision.

use std::sync::Arc;

use api_types::{
    AnswerHumanDecisionRequest, AnswerHumanDecisionResponse, AuthorityEffect,
    HumanDecisionEvidenceLink, HumanDecisionListResponse, HumanDecisionOptionResponse,
    HumanDecisionResponse, HumanDecisionResumeResponse, HumanDecisionResumeStatus,
    HumanDecisionSourceKind, HumanDecisionState,
};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use services::human_decision_service::{AnswerDecisionInput, HumanDecisionService, ResumeOutcome};

use crate::{
    errors::{ApiError, ApiResult},
    routes::{
        auth::AuthenticatedUser,
        tasks,
        validation_checks::{page_request, validate_idempotency_key},
    },
    state::AppState,
};

#[derive(Debug, Clone, Deserialize)]
pub struct HumanDecisionListQuery {
    pub cursor: Option<String>,
    pub limit: Option<i64>,
    pub state: Option<HumanDecisionState>,
}

fn service(state: &AppState) -> HumanDecisionService {
    HumanDecisionService::new(Arc::clone(&state.db), Arc::clone(&state.event_bus))
}

fn db_state(state: HumanDecisionState) -> db::HumanDecisionState {
    match state {
        HumanDecisionState::Open => db::HumanDecisionState::Open,
        HumanDecisionState::Answered => db::HumanDecisionState::Answered,
        HumanDecisionState::Superseded => db::HumanDecisionState::Superseded,
        HumanDecisionState::Cancelled => db::HumanDecisionState::Cancelled,
    }
}

fn api_state(state: db::HumanDecisionState) -> HumanDecisionState {
    match state {
        db::HumanDecisionState::Open => HumanDecisionState::Open,
        db::HumanDecisionState::Answered => HumanDecisionState::Answered,
        db::HumanDecisionState::Superseded => HumanDecisionState::Superseded,
        db::HumanDecisionState::Cancelled => HumanDecisionState::Cancelled,
    }
}

fn api_effect(effect: db::AuthorityEffect) -> AuthorityEffect {
    match effect {
        db::AuthorityEffect::None => AuthorityEffect::None,
        db::AuthorityEffect::Scope => AuthorityEffect::Scope,
        db::AuthorityEffect::Authority => AuthorityEffect::Authority,
    }
}

fn api_source_kind(kind: db::HumanDecisionSourceKind) -> HumanDecisionSourceKind {
    match kind {
        db::HumanDecisionSourceKind::CoordinationRequest => {
            HumanDecisionSourceKind::CoordinationRequest
        }
        db::HumanDecisionSourceKind::QualityRequest => HumanDecisionSourceKind::QualityRequest,
        db::HumanDecisionSourceKind::GateEvaluation => HumanDecisionSourceKind::GateEvaluation,
        db::HumanDecisionSourceKind::ValidationRun => HumanDecisionSourceKind::ValidationRun,
        db::HumanDecisionSourceKind::ExternalFeedback => HumanDecisionSourceKind::ExternalFeedback,
        db::HumanDecisionSourceKind::CoordinatorReplan => {
            HumanDecisionSourceKind::CoordinatorReplan
        }
    }
}

pub(crate) fn decision_response(
    decision: db::HumanDecisionRequest,
) -> ApiResult<HumanDecisionResponse> {
    let options: Vec<HumanDecisionOptionResponse> = serde_json::from_str(&decision.options_json)
        .map_err(|_| ApiError::internal("Stored human decision options are invalid JSON"))?;
    let evidence_links: Vec<HumanDecisionEvidenceLink> =
        serde_json::from_str(&decision.evidence_links_json)
            .map_err(|_| ApiError::internal("Stored human decision evidence is invalid JSON"))?;
    // Expose the subject category without publishing the private resume binding.
    let binding = serde_json::from_str::<serde_json::Value>(&decision.resume_binding_json)
        .map_err(|_| ApiError::internal("Stored decision binding is invalid"))?;
    let resumes_request_id = binding
        .get("request_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let range_question = binding
        .pointer("/source_subject/kind")
        .and_then(serde_json::Value::as_str)
        == Some("commit_range");
    Ok(HumanDecisionResponse {
        capture_status: None,
        capture_title: None,
        capture_work_unit_id: None,
        capture_finding_id: None,
        capture_instructions: None,
        development_capture_scope: None,
        capture_execution_id: None,
        range_question: Some(range_question),
        continuation_failed: None,
        id: decision.id,
        task_id: decision.task_id,
        source_kind: api_source_kind(decision.source_kind),
        source_id: decision.source_id,
        raised_by_execution_id: decision.raised_by_execution_id,
        authorization_version: decision.authorization_version,
        question: decision.question,
        options,
        recommended_option_id: decision.recommended_option_id,
        recommendation_rationale: decision.recommendation_rationale,
        evidence_links,
        max_authority_effect: api_effect(decision.max_authority_effect),
        state: api_state(decision.state),
        answered_by_user_id: decision.answered_by_user_id,
        answered_option_id: decision.answered_option_id,
        answer_note: decision.answer_note,
        answered_at: decision.answered_at,
        resumes_request_id,
        resume_request_id: decision.resume_request_id,
        version: decision.version,
        created_at: decision.created_at,
        updated_at: decision.updated_at,
    })
}

async fn include_captures(
    state: &AppState,
    task_id: &str,
    items: &mut [HumanDecisionResponse],
) -> ApiResult<()> {
    if items
        .iter()
        .any(|d| d.range_question == Some(true) && d.state == HumanDecisionState::Open)
    {
        let candidates = sqlx::query_as::<_, (String, String, String)>(
            "SELECT c.decision_id,c.finding_id,c.instructions FROM review_capture_candidate c
             JOIN human_decision_request d ON d.id=c.decision_id
             WHERE c.task_id=? AND d.state='open' AND NOT EXISTS (
                 SELECT 1 FROM review_correction_link l WHERE l.finding_id=c.finding_id
                 AND l.report_artifact_id=c.report_artifact_id)",
        )
        .bind(task_id)
        .fetch_all(state.db.pool())
        .await?;
        for (id, finding, instructions) in candidates {
            if let Some(item) = items.iter_mut().find(|item| item.id == id) {
                item.capture_finding_id = Some(finding);
                item.capture_instructions = Some(instructions);
            }
        }
    }
    let captures = sqlx::query_as::<_, (String, String, String, Option<String>, String, String, Option<String>)>(
        "SELECT g.decision_id,g.finding_id,g.scope,g.execution_id,f.title,
          CASE
            WHEN EXISTS (SELECT 1 FROM review_finding_resolution x WHERE x.finding_id=g.finding_id
              AND x.outcome='fixed') THEN 'fixed'
            WHEN EXISTS (SELECT 1 FROM review_finding_resolution x WHERE x.finding_id=g.finding_id) THEN 'closed'
            WHEN g.preparation_digest IS NULL THEN 'unverified'
            WHEN r.state IS NOT NULL THEN r.state
            WHEN g.execution_id IS NOT NULL AND e.status='running' THEN 'collecting'
            WHEN g.execution_id IS NOT NULL THEN 'uncertain'
            WHEN EXISTS (SELECT 1 FROM execution x WHERE x.work_unit_id=l.correction_work_unit_id
              AND x.status NOT IN ('running','pending')) THEN 'not_issued'
            ELSE 'pending' END,
          l.correction_work_unit_id
         FROM review_development_capture g
         JOIN review_finding f ON f.id=g.finding_id
         JOIN human_decision_request d ON d.id=g.decision_id
         LEFT JOIN execution e ON e.id=g.execution_id
         LEFT JOIN review_capture_receipt r ON r.decision_id=g.decision_id
         LEFT JOIN review_correction_link l ON l.task_id=g.task_id AND l.finding_id=g.finding_id
          AND l.report_artifact_id=json_extract(d.resume_binding_json,'$.source_subject.review_report_artifact_id')
         WHERE g.task_id=?",
    )
    .bind(task_id)
    .fetch_all(state.db.pool())
    .await?;
    for (id, finding, scope, execution, title, status, unit) in captures {
        if let Some(item) = items.iter_mut().find(|item| item.id == id) {
            item.capture_finding_id = Some(finding);
            item.development_capture_scope = Some(scope);
            item.capture_execution_id = execution;
            item.capture_title = Some(title);
            item.capture_status = Some(status);
            item.capture_work_unit_id = unit;
        }
    }
    Ok(())
}

pub async fn list_task_decisions(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    user: AuthenticatedUser,
    Query(query): Query<HumanDecisionListQuery>,
) -> ApiResult<Json<HumanDecisionListResponse>> {
    tasks::require_task_visible(&state, &task_id, &user).await?;
    let page = service(&state)
        .list_by_task(
            &task_id,
            query.state.map(db_state),
            &page_request(query.cursor, query.limit),
        )
        .await?;
    let failures = sqlx::query_scalar::<_, String>(
        "SELECT id FROM task_coordination_request
         WHERE task_id=? AND kind='human_decision_resume' AND state='failed'",
    )
    .bind(&task_id)
    .fetch_all(state.db.pool())
    .await?
    .into_iter()
    .collect::<std::collections::HashSet<_>>();
    let mut items = page
        .items
        .into_iter()
        .map(decision_response)
        .collect::<ApiResult<Vec<_>>>()?;
    for decision in &mut items {
        decision.continuation_failed = decision
            .resume_request_id
            .as_ref()
            .map(|id| failures.contains(id));
    }
    include_captures(&state, &task_id, &mut items).await?;
    Ok(Json(HumanDecisionListResponse {
        items,
        next_cursor: page.next_cursor,
    }))
}

pub async fn get_task_decision(
    State(state): State<AppState>,
    Path((task_id, decision_id)): Path<(String, String)>,
    user: AuthenticatedUser,
) -> ApiResult<Json<HumanDecisionResponse>> {
    tasks::require_task_visible(&state, &task_id, &user).await?;
    let decision = service(&state)
        .get(&decision_id)
        .await?
        .filter(|decision| decision.task_id == task_id)
        .ok_or_else(|| ApiError::not_found("human decision", decision_id.clone()))?;
    let mut item = decision_response(decision)?;
    include_captures(&state, &task_id, std::slice::from_mut(&mut item)).await?;
    Ok(Json(item))
}

pub async fn capture_preflight(
    State(state): State<AppState>,
    Path((task_id, decision_id)): Path<(String, String)>,
    user: AuthenticatedUser,
) -> ApiResult<Json<api_types::CapturePreflightResponse>> {
    tasks::require_task_visible(&state, &task_id, &user).await?;
    Ok(Json(
        service(&state)
            .capture_preflight(&task_id, &decision_id, &user.user_id)
            .await?,
    ))
}

pub async fn answer_task_decision(
    State(state): State<AppState>,
    Path((task_id, decision_id)): Path<(String, String)>,
    user: AuthenticatedUser,
    Json(request): Json<AnswerHumanDecisionRequest>,
) -> ApiResult<Json<AnswerHumanDecisionResponse>> {
    // Visibility first (404 for hidden Tasks). Write/admin authority is
    // decided by the service from the chosen option's authority_effect.
    tasks::require_task_visible(&state, &task_id, &user).await?;
    validate_idempotency_key(&request.idempotency_key)?;
    let capture = match (
        request.capture_finding_id,
        request.development_capture_scope,
        request.capture_preparation_digest,
    ) {
        (None, None, None) => None,
        (Some(finding_id), Some(scope), Some(preparation_digest)) => Some(db::DevelopmentCapture { finding_id, scope, preparation_digest }),
        _ => {
            return Err(ApiError::bad_request(
                "Development evidence collection requires an exact finding, scope and verified preparation",
            ))
        }
    };
    let outcome = service(&state)
        .answer_with_capture(
            AnswerDecisionInput {
                task_id: task_id.clone(),
                decision_id,
                expected_version: request.expected_version,
                option_id: request.option_id,
                user_id: user.user_id,
                note: request.note,
            },
            capture,
        )
        .await?;
    let resume = match outcome.resume {
        ResumeOutcome::Created(request) => HumanDecisionResumeResponse {
            status: HumanDecisionResumeStatus::Created,
            request_id: Some(request.id),
            code: None,
        },
        ResumeOutcome::AlreadyBound(request_id) => HumanDecisionResumeResponse {
            status: HumanDecisionResumeStatus::AlreadyBound,
            request_id: Some(request_id),
            code: None,
        },
        ResumeOutcome::Deferred { code, .. } => HumanDecisionResumeResponse {
            status: HumanDecisionResumeStatus::Deferred,
            request_id: None,
            code: Some(code.to_owned()),
        },
    };
    let mut decision = decision_response(outcome.decision)?;
    include_captures(&state, &task_id, std::slice::from_mut(&mut decision)).await?;
    Ok(Json(AnswerHumanDecisionResponse { decision, resume }))
}
