//! Exact reuse of prior Human `keep_open` range dispositions.
//!
//! A hold is durable evidence that a Human explicitly chose to leave one
//! immutable finding open. Reuse never turns that answer into a waiver,
//! resolution, correction or permission: the finding stays a Human finding,
//! stays open, and continues to gate coverage. Reuse only avoids asking the
//! same Human question again for the same immutable finding under the same
//! Task, repository, authorization, team, envelope and review policy.

use super::*;
use db::{
    CreateReviewFindingHold, HumanDecisionRepo, HumanDecisionRequest, HumanDecisionSourceKind,
    HumanDecisionState, ReviewFinding, ReviewFindingHold, ReviewLedgerRepo, ReviewRangeReport,
    TaskCoordinationRepo, TaskCoordinationRequest,
};
use serde_json::Value;
use std::collections::BTreeMap;

impl TaskReworkService {
    /// Return the valid prior `keep_open` holds for the exact human-routed
    /// findings of one range triage request. Invalid or changed provenance is
    /// simply not reused.
    pub(crate) async fn valid_range_holds(
        &self,
        request: &TaskCoordinationRequest,
        report: &ReviewRangeReport,
        findings: &[ReviewFinding],
    ) -> Result<BTreeMap<String, ReviewFindingHold>> {
        let mut valid = BTreeMap::new();
        for finding in findings {
            if let Some(hold) = self.valid_range_hold(request, report, finding).await? {
                valid.insert(finding.id.clone(), hold);
            }
        }
        Ok(valid)
    }

    pub(crate) async fn valid_range_hold(
        &self,
        request: &TaskCoordinationRequest,
        report: &ReviewRangeReport,
        finding: &ReviewFinding,
    ) -> Result<Option<ReviewFindingHold>> {
        let mut holds = ReviewLedgerRepo::list_review_finding_holds(
            &*self.db,
            &request.task_id,
            &finding.id,
            &finding.digest,
        )
        .await?;
        if holds.is_empty() {
            // Historical installs may predate V194. Derive the immutable hold
            // from an already answered keep_open decision; never copy an answer
            // into a new Decision.
            for decision in self.historical_keep_open_decisions(finding).await? {
                if self
                    .ensure_hold_from_decision(&decision, &finding.id)
                    .await?
                    .is_some()
                {
                    holds = ReviewLedgerRepo::list_review_finding_holds(
                        &*self.db,
                        &request.task_id,
                        &finding.id,
                        &finding.digest,
                    )
                    .await?;
                    break;
                }
            }
        }
        for hold in holds {
            if self
                .range_hold_is_valid(&hold, request, report, finding)
                .await?
            {
                return Ok(Some(hold));
            }
        }
        Ok(None)
    }

    async fn historical_keep_open_decisions(
        &self,
        finding: &ReviewFinding,
    ) -> Result<Vec<HumanDecisionRequest>> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT decision.id FROM human_decision_request decision
             JOIN task_coordination_request request
               ON request.id = decision.source_id AND request.task_id = decision.task_id
             JOIN review_range_report report
               ON report.report_artifact_id = request.review_report_artifact_id
              AND report.task_id = decision.task_id
             JOIN review_finding_triage triage
               ON triage.finding_id = ? AND triage.request_id = request.id
              AND triage.task_id = decision.task_id
              AND triage.report_artifact_id = report.report_artifact_id
              AND triage.disposition = 'human'
             WHERE decision.task_id = ? AND decision.state = 'answered'
               AND decision.answered_option_id = 'keep_open'
               AND decision.source_kind = 'coordination_request'
               AND request.kind = 'review_findings' AND request.state = 'triaged'
               AND report.repo_id = ?
               AND EXISTS (
                   SELECT 1 FROM json_each(json_extract(decision.resume_binding_json,
                                                        '$.source_subject.human_finding_ids')) held
                   WHERE held.value = ?
               )
             ORDER BY decision.answered_at DESC, decision.id DESC
             LIMIT 8",
        )
        .bind(&finding.id)
        .bind(&finding.task_id)
        .bind(&finding.repo_id)
        .bind(&finding.id)
        .fetch_all(self.db.pool())
        .await?;
        let mut decisions = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(decision) =
                HumanDecisionRepo::get_human_decision_request(&*self.db, &id).await?
            {
                decisions.push(decision);
            }
        }
        Ok(decisions)
    }

    /// Persist (or replay) the immutable hold implied by one answered
    /// `keep_open` Decision. The DB guard revalidates the decision, source
    /// request/report, triage and finding.
    pub(crate) async fn ensure_hold_from_decision(
        &self,
        decision: &HumanDecisionRequest,
        finding_id: &str,
    ) -> Result<Option<ReviewFindingHold>> {
        if decision.state != HumanDecisionState::Answered
            || decision.answered_option_id.as_deref() != Some("keep_open")
            || decision.source_kind != HumanDecisionSourceKind::CoordinationRequest
        {
            return Ok(None);
        }
        let Some(answered_by) = decision.answered_by_user_id.as_deref() else {
            return Ok(None);
        };
        let Some(answered_at) = decision.answered_at.as_deref() else {
            return Ok(None);
        };
        let binding: crate::human_decision_service::ResumeBinding =
            serde_json::from_str(&decision.resume_binding_json)
                .map_err(|_| ServiceError::invalid_operation("hold decision binding is invalid"))?;
        if binding.request_id != decision.source_id
            || binding.request_kind != db::TaskCoordinationRequestKind::ReviewFindings
            || binding.source_subject.get("kind").and_then(Value::as_str) != Some("commit_range")
        {
            return Ok(None);
        }
        let Some(report_id) = binding
            .source_subject
            .get("review_report_artifact_id")
            .and_then(Value::as_str)
        else {
            return Ok(None);
        };
        let Some(report_digest) = binding
            .source_subject
            .get("report_digest")
            .and_then(Value::as_str)
        else {
            return Ok(None);
        };
        let contains_finding = binding
            .source_subject
            .get("human_finding_ids")
            .and_then(Value::as_array)
            .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(finding_id)));
        if !contains_finding {
            return Ok(None);
        }
        let Some(request) =
            TaskCoordinationRepo::get_task_coordination_request(&*self.db, &binding.request_id)
                .await?
        else {
            return Ok(None);
        };
        if request.task_id != decision.task_id
            || request.kind != db::TaskCoordinationRequestKind::ReviewFindings
            || request.state != db::TaskCoordinationRequestState::Triaged
            || request.review_report_artifact_id.as_deref() != Some(report_id)
            || request.review_report_digest.as_deref() != Some(report_digest)
            || request.authorization_version != binding.authorization_version
            || decision.authorization_version != Some(binding.authorization_version)
        {
            return Ok(None);
        }
        let Some(report) = db::ReviewRangeReportRepo::get_review_range_report(&*self.db, report_id)
            .await?
            .filter(|report| {
                report.task_id == request.task_id && report.report_digest == report_digest
            })
        else {
            return Ok(None);
        };
        let Some(finding) = ReviewLedgerRepo::get_review_finding(&*self.db, finding_id).await?
        else {
            return Ok(None);
        };
        if finding.task_id != request.task_id || finding.repo_id != report.repo_id {
            return Ok(None);
        }
        let triage_human: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM review_finding_triage
                WHERE finding_id = ? AND request_id = ? AND task_id = ?
                  AND report_artifact_id = ? AND authorization_version = ?
                  AND disposition = 'human'
            )",
        )
        .bind(&finding.id)
        .bind(&request.id)
        .bind(&request.task_id)
        .bind(&report.report_artifact_id)
        .bind(request.authorization_version)
        .fetch_one(self.db.pool())
        .await?;
        if !triage_human {
            return Ok(None);
        }
        let policy = self.source_review_policy(&report).await?;
        let Some((team_digest, envelope_digest)) =
            self.decision_authority_digests(decision).await?
        else {
            return Ok(None);
        };
        let (review_policy_revision, review_policy_digest) = match policy {
            Some((revision, digest)) => (Some(revision), Some(digest)),
            None => (None, None),
        };
        let hold = ReviewLedgerRepo::create_review_finding_hold(
            &*self.db,
            CreateReviewFindingHold {
                id: new_uuid_v4(),
                task_id: request.task_id.clone(),
                repo_id: report.repo_id.clone(),
                finding_id: finding.id.clone(),
                finding_digest: finding.digest.clone(),
                decision_id: decision.id.clone(),
                decision_version: decision.version,
                source_request_id: request.id.clone(),
                source_report_artifact_id: report.report_artifact_id.clone(),
                source_report_digest: report.report_digest.clone(),
                authorization_version: request.authorization_version,
                team_digest,
                envelope_digest,
                review_policy_revision,
                review_policy_digest,
                answered_by_user_id: answered_by.to_owned(),
                answered_at: answered_at.to_owned(),
                created_at: now_rfc3339(),
            },
        )
        .await?;
        Ok(Some(hold))
    }

    /// Persist a keep_open hold for every exact finding of the answered
    /// decision. Used when the resume turn completes `keep_open`.
    pub(crate) async fn ensure_keep_open_holds_for_decision(
        &self,
        decision: &HumanDecisionRequest,
        report: &ReviewRangeReport,
        finding_ids: &[String],
    ) -> Result<Vec<ReviewFindingHold>> {
        let mut holds = Vec::new();
        for finding_id in finding_ids {
            let Some(finding) = ReviewLedgerRepo::get_review_finding(&*self.db, finding_id).await?
            else {
                return Err(ServiceError::invalid_operation(
                    "keep_open hold names a missing review finding",
                ));
            };
            if finding.task_id != report.task_id || finding.repo_id != report.repo_id {
                return Err(ServiceError::invalid_operation(
                    "keep_open hold finding is outside the exact report scope",
                ));
            }
            let Some(hold) = self.ensure_hold_from_decision(decision, finding_id).await? else {
                return Err(ServiceError::invalid_operation(
                    "keep_open hold does not match its exact answered decision",
                ));
            };
            holds.push(hold);
        }
        Ok(holds)
    }

    pub(crate) async fn range_hold_is_valid(
        &self,
        hold: &ReviewFindingHold,
        request: &TaskCoordinationRequest,
        report: &ReviewRangeReport,
        finding: &ReviewFinding,
    ) -> Result<bool> {
        if hold.task_id != request.task_id
            || hold.task_id != report.task_id
            || hold.repo_id != report.repo_id
            || finding.task_id != report.task_id
            || finding.repo_id != report.repo_id
            || hold.finding_id != finding.id
            || hold.finding_digest != finding.digest
            || hold.authorization_version != request.authorization_version
        {
            return Ok(false);
        }
        // The same current-authority predicate is enforced by the DB insertion
        // guard. A preflight snapshot alone is insufficient for either reuse
        // or the read-only UI projection.
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM review_finding_hold_current
             WHERE id = ? AND task_id = ? AND repo_id = ?
               AND finding_id = ? AND finding_digest = ?
               AND authorization_version = ?)",
        )
        .bind(&hold.id)
        .bind(&request.task_id)
        .bind(&report.repo_id)
        .bind(&finding.id)
        .bind(&finding.digest)
        .bind(request.authorization_version)
        .fetch_one(self.db.pool())
        .await?)
    }

    async fn source_review_policy(
        &self,
        report: &ReviewRangeReport,
    ) -> Result<Option<(i64, String)>> {
        Ok(sqlx::query_as(
            "SELECT policy.revision, policy.digest
             FROM review_checkpoint checkpoint
             JOIN task_review_policy_revision policy
               ON policy.task_id = checkpoint.task_id
              AND policy.revision = checkpoint.policy_revision
             WHERE checkpoint.id = ? AND checkpoint.task_id = ?",
        )
        .bind(&report.checkpoint_id)
        .bind(&report.task_id)
        .fetch_optional(self.db.pool())
        .await?)
    }

    async fn decision_authority_digests(
        &self,
        decision: &HumanDecisionRequest,
    ) -> Result<Option<(String, String)>> {
        // Use only authority frozen in the exact source/resume brief. Never
        // invent historical authority from today's coordination settings.
        let mut request_ids = Vec::new();
        if let Some(resume_id) = decision.resume_request_id.as_ref() {
            request_ids.push(resume_id);
        }
        request_ids.push(&decision.source_id);
        for request_id in request_ids {
            let Some(request) =
                TaskCoordinationRepo::get_task_coordination_request(&*self.db, request_id).await?
            else {
                continue;
            };
            if request.task_id != decision.task_id
                || decision.authorization_version != Some(request.authorization_version)
                || (request.id != decision.source_id
                    && (request.resumes_request_id.as_deref() != Some(decision.source_id.as_str())
                        || request.source_subject_id.as_deref() != Some(decision.id.as_str())))
            {
                continue;
            }
            let Ok(brief) = serde_json::from_str::<Value>(&request.brief_json) else {
                continue;
            };
            let context = match brief.get("context") {
                Some(Value::String(encoded)) => serde_json::from_str::<Value>(encoded).ok(),
                Some(Value::Object(context)) => Some(Value::Object(context.clone())),
                _ => None,
            };
            let Some(context) = context else {
                continue;
            };
            if let (Some(team), Some(envelope)) = (
                context.get("team_digest").and_then(Value::as_str),
                context.get("envelope_digest").and_then(Value::as_str),
            ) {
                if !team.is_empty() && !envelope.is_empty() {
                    return Ok(Some((team.to_owned(), envelope.to_owned())));
                }
            }
        }
        Ok(None)
    }

    /// Derive the exact set of still-open human findings whose prior holds can
    /// be reused. New or changed findings simply remain unheld.
    pub(crate) async fn held_human_findings(
        &self,
        request: &TaskCoordinationRequest,
        report: &ReviewRangeReport,
        findings: &[ReviewFinding],
    ) -> Result<BTreeMap<String, ReviewFindingHold>> {
        let findings = findings
            .iter()
            .filter(|finding| finding.task_id == request.task_id)
            .cloned()
            .collect::<Vec<_>>();
        self.valid_range_holds(request, report, &findings).await
    }
}
