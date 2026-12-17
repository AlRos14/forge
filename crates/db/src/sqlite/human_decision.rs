use super::*;
use crate::{models::*, pagination::*, repository::*};

fn map_human_decision_request(row: SqliteRow) -> Result<HumanDecisionRequest> {
    Ok(HumanDecisionRequest {
        id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        source_kind: parse_enum(row.try_get("source_kind")?)?,
        source_id: row.try_get("source_id")?,
        raised_by_execution_id: row.try_get("raised_by_execution_id")?,
        authorization_version: row.try_get("authorization_version")?,
        question: row.try_get("question")?,
        options_json: row.try_get("options_json")?,
        recommended_option_id: row.try_get("recommended_option_id")?,
        recommendation_rationale: row.try_get("recommendation_rationale")?,
        evidence_links_json: row.try_get("evidence_links_json")?,
        max_authority_effect: parse_enum(row.try_get("max_authority_effect")?)?,
        state: parse_enum(row.try_get("state")?)?,
        answered_by_user_id: row.try_get("answered_by_user_id")?,
        answered_option_id: row.try_get("answered_option_id")?,
        answer_note: row.try_get("answer_note")?,
        answered_at: row.try_get("answered_at")?,
        resume_request_id: row.try_get("resume_request_id")?,
        resume_binding_json: row.try_get("resume_binding_json")?,
        version: row.try_get("version")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

async fn get_decision_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
) -> Result<Option<HumanDecisionRequest>> {
    sqlx::query("SELECT * FROM human_decision_request WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .map(map_human_decision_request)
        .transpose()
}

async fn append_optional_event(
    db: &SqliteDb,
    tx: &mut Transaction<'_, Sqlite>,
    event: Option<&CreateDomainEvent>,
) -> Result<Option<DomainEvent>> {
    match event {
        Some(event) => Ok(Some(
            DomainEventRepo::append_event_in_tx(db, tx, event).await?,
        )),
        None => Ok(None),
    }
}

/// `0` rows from a version-guarded update: distinguish a missing row from a
/// stale version or a state that no longer permits the transition.
async fn stale_or_missing(tx: &mut Transaction<'_, Sqlite>, id: &str) -> Result<DbError> {
    Ok(if get_decision_in_tx(tx, id).await?.is_some() {
        DbError::VersionConflict
    } else {
        DbError::NotFound
    })
}

fn binding_array(binding: &serde_json::Value, key: &str) -> Result<Vec<String>> {
    let Some(value) = binding
        .get("source_subject")
        .and_then(|value| value.get(key))
    else {
        return Ok(Vec::new());
    };
    let values = value.as_array().ok_or(DbError::InvalidTransition)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut ids = Vec::with_capacity(values.len());
    for value in values {
        let id = value.as_str().ok_or(DbError::InvalidTransition)?.to_owned();
        if !seen.insert(id.clone()) {
            return Err(DbError::InvalidTransition);
        }
        ids.push(id);
    }
    Ok(ids)
}

fn binding_digest_map(
    binding: &serde_json::Value,
    key: &str,
) -> Result<Option<std::collections::BTreeMap<String, String>>> {
    let Some(value) = binding
        .get("source_subject")
        .and_then(|value| value.get(key))
    else {
        return Ok(None);
    };
    let values = value.as_object().ok_or(DbError::InvalidTransition)?;
    let mut digests = std::collections::BTreeMap::new();
    for (finding_id, digest) in values {
        digests.insert(
            finding_id.clone(),
            digest
                .as_str()
                .ok_or(DbError::InvalidTransition)?
                .to_owned(),
        );
    }
    Ok(Some(digests))
}

type RangeDecisionOptionSignature = Vec<(String, String, String, String, String)>;

fn option_authority_signature(options_json: &str) -> Result<RangeDecisionOptionSignature> {
    let value: serde_json::Value =
        serde_json::from_str(options_json).map_err(|_| DbError::InvalidTransition)?;
    let options = value.as_array().ok_or(DbError::InvalidTransition)?;
    let mut signature = Vec::with_capacity(options.len());
    for option in options {
        let field = |name: &str| {
            option
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .ok_or(DbError::InvalidTransition)
        };
        signature.push((
            field("id")?,
            field("label")?,
            field("description")?,
            field("consequence")?,
            field("authority_effect")?,
        ));
    }
    signature.sort();
    if signature.is_empty() || signature.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(DbError::InvalidTransition);
    }
    Ok(signature)
}

fn json_string_array(values: &[String]) -> Result<String> {
    serde_json::to_string(values).map_err(|_| DbError::InvalidTransition)
}

struct RangeDecisionScope {
    decision: HumanDecisionRequest,
    request_kind: String,
    request_state: String,
    request_authorization_version: i64,
    request_execution_id: Option<String>,
    report_artifact_id: String,
    report_digest: String,
    report_producer_execution_id: String,
    report_execution_id: String,
    report_repo_id: String,
    repository_set_revision: i64,
    policy_revision: i64,
    policy_digest: Option<String>,
    frozen_authorization_version: Option<i64>,
    frozen_task_version: Option<i64>,
    frozen_team_digest: Option<String>,
    frozen_envelope_digest: Option<String>,
    frozen_report_artifact_id: Option<String>,
    frozen_report_digest: Option<String>,
    human_finding_ids: Vec<String>,
    human_finding_digest_overrides: Option<std::collections::BTreeMap<String, String>>,
    correct_finding_ids: Vec<String>,
    option_signature: RangeDecisionOptionSignature,
}

async fn load_range_decision_scope(
    tx: &mut Transaction<'_, Sqlite>,
    decision_id: &str,
) -> Result<RangeDecisionScope> {
    let decision = get_decision_in_tx(tx, decision_id)
        .await?
        .ok_or(DbError::NotFound)?;
    let binding: serde_json::Value = serde_json::from_str(&decision.resume_binding_json)
        .map_err(|_| DbError::InvalidTransition)?;
    if binding
        .get("source_subject")
        .and_then(|value| value.as_object())
        .is_none()
    {
        return Err(DbError::InvalidTransition);
    }
    let request = sqlx::query(
        "SELECT kind, state, authorization_version, review_report_artifact_id,
                review_report_digest, review_producer_execution_id, execution_id
         FROM task_coordination_request WHERE id = ? AND task_id = ?",
    )
    .bind(&decision.source_id)
    .bind(&decision.task_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(DbError::NotFound)?;
    let request_kind: String = request.try_get("kind")?;
    let request_state: String = request.try_get("state")?;
    let request_authorization_version: i64 = request.try_get("authorization_version")?;
    let request_execution_id: Option<String> = request.try_get("execution_id")?;
    let report_artifact_id: String = request
        .try_get::<Option<String>, _>("review_report_artifact_id")?
        .ok_or(DbError::InvalidTransition)?;
    let report_digest: String = request
        .try_get::<Option<String>, _>("review_report_digest")?
        .ok_or(DbError::InvalidTransition)?;
    let report_producer_execution_id: String = request
        .try_get::<Option<String>, _>("review_producer_execution_id")?
        .ok_or(DbError::InvalidTransition)?;

    let report = sqlx::query(
        "SELECT report_digest, repo_id, range_id, checkpoint_id, execution_id
         FROM review_range_report WHERE report_artifact_id = ? AND task_id = ?",
    )
    .bind(&report_artifact_id)
    .bind(&decision.task_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(DbError::NotFound)?;
    let report_digest_from_report: String = report.try_get("report_digest")?;
    if report_digest != report_digest_from_report {
        return Err(DbError::InvalidTransition);
    }
    let report_repo_id: String = report.try_get("repo_id")?;
    let range_id: String = report.try_get("range_id")?;
    let checkpoint_id: String = report.try_get("checkpoint_id")?;
    let report_execution_id: String = report.try_get("execution_id")?;

    let range = sqlx::query(
        "SELECT repository_set_revision FROM review_range
         WHERE id = ? AND task_id = ? AND repo_id = ?",
    )
    .bind(&range_id)
    .bind(&decision.task_id)
    .bind(&report_repo_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(DbError::NotFound)?;
    let repository_set_revision: i64 = range.try_get("repository_set_revision")?;

    let checkpoint = sqlx::query(
        "SELECT policy_revision FROM review_checkpoint
         WHERE id = ? AND task_id = ? AND repo_id = ?",
    )
    .bind(&checkpoint_id)
    .bind(&decision.task_id)
    .bind(&report_repo_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(DbError::NotFound)?;
    let policy_revision: i64 = checkpoint.try_get("policy_revision")?;
    let policy_digest: Option<String> = sqlx::query_scalar(
        "SELECT digest FROM task_review_policy_revision
         WHERE task_id = ? AND revision = ?",
    )
    .bind(&decision.task_id)
    .bind(policy_revision)
    .fetch_optional(&mut **tx)
    .await?;

    let frozen = sqlx::query(
        "SELECT context_authorization_version, context_task_version, team_digest,
                envelope_digest, context_review_report_artifact_id,
                context_review_report_digest
         FROM review_brief_historical_scope
         WHERE request_id = ? AND task_id = ?",
    )
    .bind(&decision.source_id)
    .bind(&decision.task_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(DbError::NotFound)?;
    let binding_request_id = binding
        .get("request_id")
        .and_then(serde_json::Value::as_str);
    let binding_request_kind = binding
        .get("request_kind")
        .and_then(serde_json::Value::as_str);
    let binding_authorization_version = binding
        .get("authorization_version")
        .and_then(serde_json::Value::as_i64);
    let source_subject = binding
        .get("source_subject")
        .and_then(serde_json::Value::as_object)
        .ok_or(DbError::InvalidTransition)?;
    if binding_request_id != Some(decision.source_id.as_str())
        || binding_request_kind != Some("review_findings")
        || binding_authorization_version != decision.authorization_version
        || source_subject
            .get("kind")
            .and_then(serde_json::Value::as_str)
            != Some("commit_range")
        || source_subject
            .get("review_report_artifact_id")
            .and_then(serde_json::Value::as_str)
            != Some(report_artifact_id.as_str())
        || source_subject
            .get("report_digest")
            .and_then(serde_json::Value::as_str)
            != Some(report_digest_from_report.as_str())
    {
        return Err(DbError::InvalidTransition);
    }

    let human_finding_ids = binding_array(&binding, "human_finding_ids")?;
    let human_finding_digest_overrides = binding_digest_map(&binding, "human_finding_digests")?;
    if let Some(digests) = &human_finding_digest_overrides {
        if digests.len() != human_finding_ids.len()
            || human_finding_ids
                .iter()
                .any(|finding_id| !digests.contains_key(finding_id))
        {
            return Err(DbError::InvalidTransition);
        }
    }
    let correct_finding_ids = binding_array(&binding, "correct_finding_ids")?;
    Ok(RangeDecisionScope {
        option_signature: option_authority_signature(&decision.options_json)?,
        human_finding_ids,
        human_finding_digest_overrides,
        correct_finding_ids,
        decision,
        request_kind,
        request_state,
        request_authorization_version,
        request_execution_id,
        report_artifact_id,
        report_digest: report_digest_from_report,
        report_producer_execution_id,
        report_execution_id,
        report_repo_id,
        repository_set_revision,
        policy_revision,
        policy_digest,
        frozen_authorization_version: frozen.try_get("context_authorization_version")?,
        frozen_task_version: frozen.try_get("context_task_version")?,
        frozen_team_digest: frozen.try_get("team_digest")?,
        frozen_envelope_digest: frozen.try_get("envelope_digest")?,
        frozen_report_artifact_id: frozen.try_get("context_review_report_artifact_id")?,
        frozen_report_digest: frozen.try_get("context_review_report_digest")?,
    })
}

async fn load_finding_pairs(
    tx: &mut Transaction<'_, Sqlite>,
    task_id: &str,
    repo_id: &str,
    finding_ids: &[String],
) -> Result<Vec<(String, String)>> {
    let mut pairs = Vec::with_capacity(finding_ids.len());
    for finding_id in finding_ids {
        let digest: Option<String> = sqlx::query_scalar(
            "SELECT digest FROM review_finding
             WHERE id = ? AND task_id = ? AND repo_id = ?",
        )
        .bind(finding_id)
        .bind(task_id)
        .bind(repo_id)
        .fetch_optional(&mut **tx)
        .await?;
        pairs.push((
            finding_id.clone(),
            digest.ok_or(DbError::InvalidTransition)?,
        ));
    }
    Ok(pairs)
}

#[async_trait]
impl HumanDecisionRepo for SqliteDb {
    async fn create_human_decision_request(
        &self,
        input: CreateHumanDecisionRequest,
        event: Option<CreateDomainEvent>,
    ) -> Result<HumanDecisionWrite> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let existing = sqlx::query(
            "SELECT * FROM human_decision_request
             WHERE source_kind = ? AND source_id = ?
               AND COALESCE(authorization_version, 0) = COALESCE(?, 0)",
        )
        .bind(input.source_kind.to_string())
        .bind(&input.source_id)
        .bind(input.authorization_version)
        .fetch_optional(&mut *tx)
        .await?
        .map(map_human_decision_request)
        .transpose()?;
        if let Some(existing) = existing {
            if existing.task_id != input.task_id
                || existing.question != input.question
                || existing.options_json != input.options_json
                || existing.recommended_option_id != input.recommended_option_id
                || existing.evidence_links_json != input.evidence_links_json
                || existing.max_authority_effect != input.max_authority_effect
                || existing.resume_binding_json != input.resume_binding_json
            {
                return Err(DbError::IdempotencyConflict);
            }
            tx.commit().await?;
            return Ok(HumanDecisionWrite {
                decision: existing,
                created: false,
                event: None,
            });
        }
        sqlx::query(
            "INSERT INTO human_decision_request (
                id, task_id, source_kind, source_id, raised_by_execution_id,
                authorization_version, question, options_json, recommended_option_id,
                recommendation_rationale, evidence_links_json, max_authority_effect,
                state, resume_binding_json, version, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'open', ?, 1, ?, ?)",
        )
        .bind(&input.id)
        .bind(&input.task_id)
        .bind(input.source_kind.to_string())
        .bind(&input.source_id)
        .bind(&input.raised_by_execution_id)
        .bind(input.authorization_version)
        .bind(&input.question)
        .bind(&input.options_json)
        .bind(&input.recommended_option_id)
        .bind(&input.recommendation_rationale)
        .bind(&input.evidence_links_json)
        .bind(input.max_authority_effect.to_string())
        .bind(&input.resume_binding_json)
        .bind(&input.created_at)
        .bind(&input.created_at)
        .execute(&mut *tx)
        .await
        .map_err(check_error)?;
        let decision = get_decision_in_tx(&mut tx, &input.id)
            .await?
            .ok_or(DbError::NotFound)?;
        let event = append_optional_event(self, &mut tx, event.as_ref()).await?;
        tx.commit().await?;
        Ok(HumanDecisionWrite {
            decision,
            created: true,
            event,
        })
    }

    async fn answer_human_decision(
        &self,
        input: AnswerHumanDecision,
        event: Option<CreateDomainEvent>,
    ) -> Result<HumanDecisionWrite> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        // A range answer from an earlier authorization cannot create a
        // continuation. Keep the question as evidence instead of saving an
        // apparently successful answer that can never be applied.
        let stale_range: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM human_decision_request d
             JOIN task_coordination c ON c.task_id=d.task_id
             WHERE d.id=? AND d.state='open' AND d.source_kind='coordination_request'
               AND json_extract(d.resume_binding_json,'$.source_subject.kind')='commit_range'
               AND d.authorization_version <> c.authorization_version)",
        )
        .bind(&input.id)
        .fetch_one(&mut *tx)
        .await?;
        if stale_range {
            return Err(DbError::VersionConflict);
        }
        let updated = sqlx::query(
            "UPDATE human_decision_request SET
                state = 'answered', answered_option_id = ?, answered_by_user_id = ?,
                answer_note = ?, answered_at = ?, version = version + 1, updated_at = ?
             WHERE id = ? AND version = ? AND state = 'open'",
        )
        .bind(&input.option_id)
        .bind(&input.answered_by_user_id)
        .bind(&input.note)
        .bind(&input.answered_at)
        .bind(&input.answered_at)
        .bind(&input.id)
        .bind(input.expected_version)
        .execute(&mut *tx)
        .await
        .map_err(check_error)?;
        if updated.rows_affected() != 1 {
            return Err(stale_or_missing(&mut tx, &input.id).await?);
        }
        if let Some(capture) = input.development_capture {
            sqlx::query(
                "INSERT INTO review_development_capture(decision_id,task_id,finding_id,scope,preparation_digest)
                 SELECT id,task_id,?,?,? FROM human_decision_request WHERE id=?",
            )
            .bind(capture.finding_id)
            .bind(capture.scope)
            .bind(capture.preparation_digest)
            .bind(&input.id)
            .execute(&mut *tx)
            .await
            .map_err(check_error)?;
        }
        let decision = get_decision_in_tx(&mut tx, &input.id)
            .await?
            .ok_or(DbError::NotFound)?;
        let event = append_optional_event(self, &mut tx, event.as_ref()).await?;
        tx.commit().await?;
        Ok(HumanDecisionWrite {
            decision,
            created: false,
            event,
        })
    }

    async fn close_human_decision(
        &self,
        id: &str,
        expected_version: i64,
        to_state: HumanDecisionState,
        updated_at: &str,
        event: Option<CreateDomainEvent>,
    ) -> Result<HumanDecisionWrite> {
        if !matches!(
            to_state,
            HumanDecisionState::Superseded | HumanDecisionState::Cancelled
        ) {
            return Err(DbError::InvalidTransition);
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = sqlx::query(
            "UPDATE human_decision_request SET state = ?, version = version + 1, updated_at = ?
             WHERE id = ? AND version = ? AND state = 'open'",
        )
        .bind(to_state.to_string())
        .bind(updated_at)
        .bind(id)
        .bind(expected_version)
        .execute(&mut *tx)
        .await
        .map_err(check_error)?;
        if updated.rows_affected() != 1 {
            return Err(stale_or_missing(&mut tx, id).await?);
        }
        let decision = get_decision_in_tx(&mut tx, id)
            .await?
            .ok_or(DbError::NotFound)?;
        let event = append_optional_event(self, &mut tx, event.as_ref()).await?;
        tx.commit().await?;
        Ok(HumanDecisionWrite {
            decision,
            created: false,
            event,
        })
    }

    async fn supersede_obsolete_range_decision(
        &self,
        id: &str,
        expected_version: i64,
        updated_at: &str,
        event: Option<CreateDomainEvent>,
    ) -> Result<HumanDecisionWrite> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = sqlx::query(
            "UPDATE human_decision_request SET state = 'superseded', version = version + 1, updated_at = ?
             WHERE id = ? AND version = ? AND state = 'open'
               AND EXISTS (SELECT 1 FROM obsolete_range_human_question proof
                           WHERE proof.decision_id = human_decision_request.id
                             AND proof.task_id = human_decision_request.task_id)",
        )
        .bind(updated_at)
        .bind(id)
        .bind(expected_version)
        .execute(&mut *tx)
        .await
        .map_err(check_error)?;
        if updated.rows_affected() != 1 {
            return Err(stale_or_missing(&mut tx, id).await?);
        }
        let decision = get_decision_in_tx(&mut tx, id)
            .await?
            .ok_or(DbError::NotFound)?;
        let event = append_optional_event(self, &mut tx, event.as_ref()).await?;
        tx.commit().await?;
        Ok(HumanDecisionWrite {
            decision,
            created: false,
            event,
        })
    }

    async fn supersede_held_range_decision(
        &self,
        id: &str,
        expected_version: i64,
        updated_at: &str,
        event: Option<CreateDomainEvent>,
    ) -> Result<HumanDecisionWrite> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = sqlx::query(
            "UPDATE human_decision_request AS decision
             SET state = 'superseded', version = version + 1, updated_at = ?
             WHERE decision.id = ? AND decision.version = ? AND decision.state = 'open'
               AND decision.source_kind = 'coordination_request'
               AND json_extract(decision.resume_binding_json, '$.source_subject.kind') = 'commit_range'
               AND json_type(decision.resume_binding_json, '$.source_subject.human_finding_ids') = 'array'
               AND json_array_length(decision.resume_binding_json, '$.source_subject.human_finding_ids') > 0
               AND EXISTS (
                   SELECT 1 FROM task_coordination_request request
                   JOIN review_range_report report
                     ON report.report_artifact_id = request.review_report_artifact_id
                    AND report.task_id = request.task_id
                   JOIN review_range_question_reconciliation_source current_source
                     ON current_source.request_id = request.id
                    AND current_source.report_artifact_id = report.report_artifact_id
                   WHERE request.id = decision.source_id AND request.task_id = decision.task_id
                     AND request.kind = 'review_findings' AND request.state = 'triaged'
                     AND request.authorization_version = decision.authorization_version
                     AND request.review_report_digest = report.report_digest
                     AND json_extract(decision.resume_binding_json, '$.request_id') = request.id
                     AND json_extract(decision.resume_binding_json, '$.authorization_version') = request.authorization_version
                     AND json_extract(decision.resume_binding_json, '$.source_subject.review_report_artifact_id') = report.report_artifact_id
                     AND json_extract(decision.resume_binding_json, '$.source_subject.report_digest') = report.report_digest
                     AND NOT EXISTS (
                         SELECT 1 FROM json_each(json_extract(decision.resume_binding_json,
                                                     '$.source_subject.human_finding_ids')) subject
                         WHERE subject.type != 'text' OR NOT EXISTS (
                             SELECT 1 FROM review_finding_hold_use receipt
                             JOIN review_finding_hold_current hold ON hold.id = receipt.hold_id
                             JOIN review_finding_triage triage
                               ON triage.request_id = receipt.request_id
                              AND triage.finding_id = receipt.finding_id
                              AND triage.disposition = 'human'
                             WHERE receipt.task_id = decision.task_id
                               AND receipt.request_id = request.id
                               AND receipt.report_artifact_id = report.report_artifact_id
                               AND receipt.authorization_version = request.authorization_version
                               AND receipt.finding_id = subject.value
                               AND hold.task_id = decision.task_id AND hold.repo_id = report.repo_id
                               AND hold.finding_id = subject.value
                               AND EXISTS (
                                   SELECT 1 FROM json_each(decision.resume_binding_json,
                                       '$.source_subject.human_finding_digests') fingerprint
                                   WHERE fingerprint.key = subject.value
                                     AND fingerprint.value = hold.finding_digest
                               )
                         )
                     )
               )",
        )
        .bind(updated_at)
        .bind(id)
        .bind(expected_version)
        .execute(&mut *tx)
        .await
        .map_err(check_error)?;
        if updated.rows_affected() != 1 {
            return Err(DbError::VersionConflict);
        }
        let decision = get_decision_in_tx(&mut tx, id)
            .await?
            .ok_or(DbError::NotFound)?;
        let event = append_optional_event(self, &mut tx, event.as_ref()).await?;
        tx.commit().await?;
        Ok(HumanDecisionWrite {
            decision,
            created: false,
            event,
        })
    }

    async fn supersede_redundant_range_human_decision(
        &self,
        input: SupersedeRangeHumanDecision,
        event: Option<CreateDomainEvent>,
    ) -> Result<RangeHumanDecisionSupersessionWrite> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let superseded = load_range_decision_scope(&mut tx, &input.superseded_decision_id).await?;
        let replacement =
            load_range_decision_scope(&mut tx, &input.replacement_decision_id).await?;

        let invalid = DbError::VersionConflict;
        if superseded.decision.task_id != replacement.decision.task_id
            || superseded.decision.id == replacement.decision.id
            || superseded.decision.state != HumanDecisionState::Open
            || !matches!(
                replacement.decision.state,
                HumanDecisionState::Open | HumanDecisionState::Answered
            )
            || superseded.decision.version != input.expected_version
            || superseded.decision.resume_request_id.is_some()
            || (replacement.decision.state == HumanDecisionState::Open
                && replacement.decision.resume_request_id.is_some())
            || superseded.decision.source_kind != HumanDecisionSourceKind::CoordinationRequest
            || replacement.decision.source_kind != HumanDecisionSourceKind::CoordinationRequest
            || superseded.request_kind != "review_findings"
            || replacement.request_kind != "review_findings"
            || superseded.request_state != "triaged"
            || replacement.request_state != "triaged"
            || (
                superseded.decision.created_at.as_str(),
                superseded.decision.id.as_str(),
            ) >= (
                replacement.decision.created_at.as_str(),
                replacement.decision.id.as_str(),
            )
        {
            return Err(invalid);
        }
        let Some(authorization_version) = superseded.decision.authorization_version else {
            return Err(invalid);
        };
        if replacement.decision.authorization_version != Some(authorization_version)
            || superseded.request_authorization_version != authorization_version
            || replacement.request_authorization_version != authorization_version
            || superseded.frozen_authorization_version != Some(authorization_version)
            || replacement.frozen_authorization_version != Some(authorization_version)
        {
            return Err(invalid);
        }
        if superseded.report_repo_id != replacement.report_repo_id
            || superseded.report_artifact_id
                != superseded
                    .frozen_report_artifact_id
                    .clone()
                    .unwrap_or_default()
            || replacement.report_artifact_id
                != replacement
                    .frozen_report_artifact_id
                    .clone()
                    .unwrap_or_default()
            || superseded.report_digest
                != superseded.frozen_report_digest.clone().unwrap_or_default()
            || replacement.report_digest
                != replacement.frozen_report_digest.clone().unwrap_or_default()
            || superseded.report_producer_execution_id != superseded.report_execution_id
            || replacement.report_producer_execution_id != replacement.report_execution_id
        {
            return Err(invalid);
        }

        let current: Option<(i64, String, String, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT authorization_version, team_digest, envelope_digest,
                    review_policy_revision, review_policy_digest
             FROM review_finding_hold_current_scope WHERE task_id = ?",
        )
        .bind(&superseded.decision.task_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((
            current_authorization_version,
            current_team_digest,
            current_envelope_digest,
            current_policy_revision,
            current_policy_digest,
        )) = current
        else {
            return Err(invalid);
        };
        if current_authorization_version != authorization_version
            || current_team_digest != superseded.frozen_team_digest.clone().unwrap_or_default()
            || current_team_digest != replacement.frozen_team_digest.clone().unwrap_or_default()
            || current_envelope_digest
                != superseded
                    .frozen_envelope_digest
                    .clone()
                    .unwrap_or_default()
            || current_envelope_digest
                != replacement
                    .frozen_envelope_digest
                    .clone()
                    .unwrap_or_default()
            || current_policy_revision != Some(superseded.policy_revision)
            || current_policy_revision != Some(replacement.policy_revision)
            || current_policy_digest != superseded.policy_digest
            || current_policy_digest != replacement.policy_digest
        {
            return Err(invalid);
        }
        let task_version: i64 =
            sqlx::query_scalar("SELECT version FROM task WHERE id = ? AND deleted_at IS NULL")
                .bind(&superseded.decision.task_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(DbError::NotFound)?;
        // Superseding a stale question grants no authority. The replacement
        // must pin today's Task; the old question may predate Task edits while
        // its exact findings, policy, team and authorization still match.
        if !matches!(superseded.frozen_task_version, Some(version) if version >= 1 && version <= task_version)
            || replacement.frozen_task_version != Some(task_version)
        {
            return Err(invalid);
        }

        let current_repository_set_revision: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM task_repository_set_revision
             WHERE task_id = ? AND state = 'current'",
        )
        .bind(&superseded.decision.task_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current_repository_set_revision != Some(superseded.repository_set_revision)
            || current_repository_set_revision != Some(replacement.repository_set_revision)
        {
            return Err(invalid);
        }
        let repository_roles: Option<String> = sqlx::query_scalar(
            "SELECT role FROM task_repository_set_revision_repo
             WHERE task_id = ? AND revision = ? AND repo_id = ?",
        )
        .bind(&superseded.decision.task_id)
        .bind(superseded.repository_set_revision)
        .bind(&superseded.report_repo_id)
        .fetch_optional(&mut *tx)
        .await?;
        if !matches!(repository_roles.as_deref(), Some("primary" | "affected")) {
            return Err(invalid);
        }

        let coordinator: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT coordinator_actor_kind, coordinator_actor_id
             FROM task_coordination WHERE task_id = ?",
        )
        .bind(&superseded.decision.task_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((Some(coordinator_kind), Some(coordinator_id))) = coordinator else {
            return Err(invalid);
        };
        for execution_id in [
            superseded.request_execution_id.as_deref(),
            replacement.request_execution_id.as_deref(),
        ] {
            let Some(execution_id) = execution_id else {
                return Err(invalid);
            };
            let actor: Option<(String, String)> = sqlx::query_as(
                "SELECT actor_kind, actor_id FROM execution
                 WHERE id = ? AND task_id = ?",
            )
            .bind(execution_id)
            .bind(&superseded.decision.task_id)
            .fetch_optional(&mut *tx)
            .await?;
            if actor != Some((coordinator_kind.clone(), coordinator_id.clone())) {
                return Err(invalid);
            }
        }

        let replacement_is_current: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM review_range_correction_request_current current
                WHERE current.request_id = ? AND current.task_id = ?
                  AND current.report_artifact_id = ?
                  AND current.authorization_version = ?
            )",
        )
        .bind(&replacement.decision.source_id)
        .bind(&replacement.decision.task_id)
        .bind(&replacement.report_artifact_id)
        .bind(authorization_version)
        .fetch_one(&mut *tx)
        .await?;
        if !replacement_is_current {
            return Err(invalid);
        }
        let active_resume: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM task_coordination_request
                WHERE task_id = ? AND resumes_request_id = ?
            )",
        )
        .bind(&superseded.decision.task_id)
        .bind(&superseded.decision.source_id)
        .fetch_one(&mut *tx)
        .await?;
        if active_resume {
            return Err(invalid);
        }
        if replacement.decision.state == HumanDecisionState::Answered {
            let exact_resume: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM task_coordination_request resume
                    WHERE resume.id = ? AND resume.task_id = ?
                      AND resume.kind = 'human_decision_resume'
                      AND resume.resumes_request_id = ?
                      AND resume.source_subject_kind = 'human_decision'
                      AND resume.source_subject_id = ?
                      AND resume.authorization_version = ?
                )",
            )
            .bind(&replacement.decision.resume_request_id)
            .bind(&replacement.decision.task_id)
            .bind(&replacement.decision.source_id)
            .bind(&replacement.decision.id)
            .bind(authorization_version)
            .fetch_one(&mut *tx)
            .await?;
            if !exact_resume
                || replacement.decision.answered_by_user_id.is_none()
                || replacement.decision.answered_at.is_none()
                || !matches!(
                    replacement.decision.answered_option_id.as_deref(),
                    Some("correct" | "keep_open")
                )
            {
                return Err(invalid);
            }
        } else {
            let replacement_resume: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM task_coordination_request
                 WHERE task_id = ? AND resumes_request_id = ?)",
            )
            .bind(&replacement.decision.task_id)
            .bind(&replacement.decision.source_id)
            .fetch_one(&mut *tx)
            .await?;
            if replacement_resume {
                return Err(invalid);
            }
        }

        if superseded.option_signature != replacement.option_signature
            || superseded.human_finding_ids.is_empty()
            || replacement.human_finding_ids.is_empty()
            || superseded.human_finding_ids.len() != replacement.human_finding_ids.len()
            || superseded
                .human_finding_ids
                .iter()
                .any(|finding_id| !replacement.human_finding_ids.contains(finding_id))
        {
            return Err(invalid);
        }

        let superseded_human = load_finding_pairs(
            &mut tx,
            &superseded.decision.task_id,
            &superseded.report_repo_id,
            &superseded.human_finding_ids,
        )
        .await?;
        let replacement_human = load_finding_pairs(
            &mut tx,
            &replacement.decision.task_id,
            &replacement.report_repo_id,
            &replacement.human_finding_ids,
        )
        .await?;
        if superseded_human.len() != replacement_human.len() {
            return Err(invalid);
        }
        for (pairs, overrides) in [
            (
                &superseded_human,
                &superseded.human_finding_digest_overrides,
            ),
            (
                &replacement_human,
                &replacement.human_finding_digest_overrides,
            ),
        ] {
            if let Some(overrides) = overrides {
                for (finding_id, digest) in pairs {
                    if overrides.get(finding_id) != Some(digest) {
                        return Err(invalid);
                    }
                }
            }
        }
        for (finding_id, digest) in &superseded_human {
            let covered = replacement_human
                .iter()
                .find(|(candidate_id, _)| candidate_id == finding_id);
            if covered.map(|(_, candidate_digest)| candidate_digest) != Some(digest) {
                return Err(invalid);
            }
        }
        for (finding_id, digest) in &replacement_human {
            let covered = superseded_human
                .iter()
                .find(|(candidate_id, _)| candidate_id == finding_id);
            if covered.map(|(_, candidate_digest)| candidate_digest) != Some(digest) {
                return Err(invalid);
            }
        }
        let superseded_correct = load_finding_pairs(
            &mut tx,
            &superseded.decision.task_id,
            &superseded.report_repo_id,
            &superseded.correct_finding_ids,
        )
        .await?;
        let replacement_correct = load_finding_pairs(
            &mut tx,
            &replacement.decision.task_id,
            &replacement.report_repo_id,
            &replacement.correct_finding_ids,
        )
        .await?;
        for (finding_id, _) in &superseded_correct {
            let handled: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM review_correction_link link
                    JOIN work_unit unit
                      ON unit.id = link.correction_work_unit_id
                     AND unit.task_id = link.task_id
                    WHERE link.task_id = ? AND link.finding_id = ? AND link.repo_id = ?
                      AND unit.status IN ('open', 'completed')
                ) OR EXISTS(
                    SELECT 1 FROM review_finding_resolution resolution
                    WHERE resolution.task_id = ? AND resolution.finding_id = ?
                      AND resolution.repo_id = ?
                )",
            )
            .bind(&superseded.decision.task_id)
            .bind(finding_id)
            .bind(&superseded.report_repo_id)
            .bind(&superseded.decision.task_id)
            .bind(finding_id)
            .bind(&superseded.report_repo_id)
            .fetch_one(&mut *tx)
            .await?;
            if !handled {
                return Err(invalid);
            }
        }

        let newer_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM human_decision_request
             WHERE task_id = ? AND state IN ('open', 'answered')
               AND source_kind = 'coordination_request'
               AND (created_at > ? OR (created_at = ? AND id > ?))
             ORDER BY created_at, id",
        )
        .bind(&superseded.decision.task_id)
        .bind(&replacement.decision.created_at)
        .bind(&replacement.decision.created_at)
        .bind(&replacement.decision.id)
        .fetch_all(&mut *tx)
        .await?;
        for newer_id in newer_ids {
            let newer = match load_range_decision_scope(&mut tx, &newer_id).await {
                Ok(scope) => scope,
                Err(DbError::InvalidTransition | DbError::NotFound) => continue,
                Err(error) => return Err(error),
            };
            if !matches!(
                newer.decision.state,
                HumanDecisionState::Open | HumanDecisionState::Answered
            ) || newer.decision.authorization_version != Some(authorization_version)
                || newer.request_kind != "review_findings"
                || newer.request_state != "triaged"
                || newer.request_authorization_version != authorization_version
                || newer.frozen_authorization_version != Some(authorization_version)
                || newer.human_finding_ids.len() != replacement.human_finding_ids.len()
                || newer
                    .human_finding_ids
                    .iter()
                    .any(|finding_id| !replacement.human_finding_ids.contains(finding_id))
                || newer.option_signature != replacement.option_signature
                || newer.frozen_team_digest != replacement.frozen_team_digest
                || newer.frozen_envelope_digest != replacement.frozen_envelope_digest
                || newer.frozen_task_version != replacement.frozen_task_version
                || newer.report_repo_id != replacement.report_repo_id
                || newer.policy_revision != replacement.policy_revision
                || newer.policy_digest != replacement.policy_digest
                || newer.repository_set_revision != replacement.repository_set_revision
            {
                continue;
            }
            let newer_is_current: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM review_range_correction_request_current current
                    WHERE current.request_id = ? AND current.task_id = ?
                      AND current.report_artifact_id = ?
                      AND current.authorization_version = ?
                )",
            )
            .bind(&newer.decision.source_id)
            .bind(&newer.decision.task_id)
            .bind(&newer.report_artifact_id)
            .bind(authorization_version)
            .fetch_one(&mut *tx)
            .await?;
            if newer_is_current {
                return Err(invalid);
            }
        }

        let superseded_human_ids_json = json_string_array(&superseded.human_finding_ids)?;
        let superseded_human_digests = superseded_human
            .iter()
            .map(|(_, digest)| digest.clone())
            .collect::<Vec<_>>();
        let superseded_human_digests_json = json_string_array(&superseded_human_digests)?;
        let superseded_correct_ids_json = json_string_array(&superseded.correct_finding_ids)?;
        let superseded_correct_digests = superseded_correct
            .iter()
            .map(|(_, digest)| digest.clone())
            .collect::<Vec<_>>();
        let superseded_correct_digests_json = json_string_array(&superseded_correct_digests)?;
        let replacement_human_ids_json = json_string_array(&replacement.human_finding_ids)?;
        let replacement_human_digests = replacement_human
            .iter()
            .map(|(_, digest)| digest.clone())
            .collect::<Vec<_>>();
        let replacement_human_digests_json = json_string_array(&replacement_human_digests)?;
        let replacement_correct_ids_json = json_string_array(&replacement.correct_finding_ids)?;
        let replacement_correct_digests = replacement_correct
            .iter()
            .map(|(_, digest)| digest.clone())
            .collect::<Vec<_>>();
        let replacement_correct_digests_json = json_string_array(&replacement_correct_digests)?;

        let receipt = RangeHumanDecisionSupersession {
            id: input.receipt_id,
            task_id: superseded.decision.task_id.clone(),
            superseded_decision_id: superseded.decision.id.clone(),
            superseded_decision_version: input.expected_version,
            superseded_request_id: superseded.decision.source_id.clone(),
            superseded_report_artifact_id: superseded.report_artifact_id.clone(),
            superseded_report_digest: superseded.report_digest.clone(),
            replacement_decision_id: replacement.decision.id.clone(),
            replacement_request_id: replacement.decision.source_id.clone(),
            replacement_report_artifact_id: replacement.report_artifact_id.clone(),
            replacement_report_digest: replacement.report_digest.clone(),
            authorization_version,
            task_version,
            team_digest: current_team_digest,
            envelope_digest: current_envelope_digest,
            review_policy_revision: current_policy_revision,
            review_policy_digest: current_policy_digest,
            repository_set_revision: superseded.repository_set_revision,
            repo_id: superseded.report_repo_id.clone(),
            superseded_human_finding_ids_json: superseded_human_ids_json,
            superseded_human_finding_digests_json: superseded_human_digests_json,
            superseded_correct_finding_ids_json: superseded_correct_ids_json,
            superseded_correct_finding_digests_json: superseded_correct_digests_json,
            replacement_human_finding_ids_json: replacement_human_ids_json,
            replacement_human_finding_digests_json: replacement_human_digests_json,
            replacement_correct_finding_ids_json: replacement_correct_ids_json,
            replacement_correct_finding_digests_json: replacement_correct_digests_json,
            superseded_options_json: superseded.decision.options_json.clone(),
            replacement_options_json: replacement.decision.options_json.clone(),
            created_at: input.superseded_at.clone(),
        };

        sqlx::query(
            "INSERT INTO range_human_decision_supersession (
                id, task_id, superseded_decision_id, superseded_decision_version,
                superseded_request_id, superseded_report_artifact_id,
                superseded_report_digest, replacement_decision_id,
                replacement_request_id, replacement_report_artifact_id,
                replacement_report_digest, authorization_version, task_version,
                team_digest, envelope_digest, review_policy_revision,
                review_policy_digest, repository_set_revision, repo_id,
                superseded_human_finding_ids_json,
                superseded_human_finding_digests_json,
                superseded_correct_finding_ids_json,
                superseded_correct_finding_digests_json,
                replacement_human_finding_ids_json,
                replacement_human_finding_digests_json,
                replacement_correct_finding_ids_json,
                replacement_correct_finding_digests_json,
                superseded_options_json, replacement_options_json, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                       ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&receipt.id)
        .bind(&receipt.task_id)
        .bind(&receipt.superseded_decision_id)
        .bind(receipt.superseded_decision_version)
        .bind(&receipt.superseded_request_id)
        .bind(&receipt.superseded_report_artifact_id)
        .bind(&receipt.superseded_report_digest)
        .bind(&receipt.replacement_decision_id)
        .bind(&receipt.replacement_request_id)
        .bind(&receipt.replacement_report_artifact_id)
        .bind(&receipt.replacement_report_digest)
        .bind(receipt.authorization_version)
        .bind(receipt.task_version)
        .bind(&receipt.team_digest)
        .bind(&receipt.envelope_digest)
        .bind(receipt.review_policy_revision)
        .bind(&receipt.review_policy_digest)
        .bind(receipt.repository_set_revision)
        .bind(&receipt.repo_id)
        .bind(&receipt.superseded_human_finding_ids_json)
        .bind(&receipt.superseded_human_finding_digests_json)
        .bind(&receipt.superseded_correct_finding_ids_json)
        .bind(&receipt.superseded_correct_finding_digests_json)
        .bind(&receipt.replacement_human_finding_ids_json)
        .bind(&receipt.replacement_human_finding_digests_json)
        .bind(&receipt.replacement_correct_finding_ids_json)
        .bind(&receipt.replacement_correct_finding_digests_json)
        .bind(&receipt.superseded_options_json)
        .bind(&receipt.replacement_options_json)
        .bind(&receipt.created_at)
        .execute(&mut *tx)
        .await
        .map_err(check_error)?;

        let updated = sqlx::query(
            "UPDATE human_decision_request
             SET state = 'superseded', version = version + 1, updated_at = ?
             WHERE id = ? AND version = ? AND state = 'open'
               AND resume_request_id IS NULL",
        )
        .bind(&input.superseded_at)
        .bind(&input.superseded_decision_id)
        .bind(input.expected_version)
        .execute(&mut *tx)
        .await
        .map_err(check_error)?;
        if updated.rows_affected() != 1 {
            return Err(stale_or_missing(&mut tx, &input.superseded_decision_id).await?);
        }
        let decision = get_decision_in_tx(&mut tx, &input.superseded_decision_id)
            .await?
            .ok_or(DbError::NotFound)?;
        let event = append_optional_event(self, &mut tx, event.as_ref()).await?;
        tx.commit().await?;
        Ok(RangeHumanDecisionSupersessionWrite {
            decision,
            receipt,
            event,
        })
    }

    async fn get_range_human_decision_supersession(
        &self,
        id: &str,
    ) -> Result<Option<RangeHumanDecisionSupersession>> {
        let row = sqlx::query("SELECT * FROM range_human_decision_supersession WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| {
            Ok(RangeHumanDecisionSupersession {
                id: row.try_get("id")?,
                task_id: row.try_get("task_id")?,
                superseded_decision_id: row.try_get("superseded_decision_id")?,
                superseded_decision_version: row.try_get("superseded_decision_version")?,
                superseded_request_id: row.try_get("superseded_request_id")?,
                superseded_report_artifact_id: row.try_get("superseded_report_artifact_id")?,
                superseded_report_digest: row.try_get("superseded_report_digest")?,
                replacement_decision_id: row.try_get("replacement_decision_id")?,
                replacement_request_id: row.try_get("replacement_request_id")?,
                replacement_report_artifact_id: row.try_get("replacement_report_artifact_id")?,
                replacement_report_digest: row.try_get("replacement_report_digest")?,
                authorization_version: row.try_get("authorization_version")?,
                task_version: row.try_get("task_version")?,
                team_digest: row.try_get("team_digest")?,
                envelope_digest: row.try_get("envelope_digest")?,
                review_policy_revision: row.try_get("review_policy_revision")?,
                review_policy_digest: row.try_get("review_policy_digest")?,
                repository_set_revision: row.try_get("repository_set_revision")?,
                repo_id: row.try_get("repo_id")?,
                superseded_human_finding_ids_json: row
                    .try_get("superseded_human_finding_ids_json")?,
                superseded_human_finding_digests_json: row
                    .try_get("superseded_human_finding_digests_json")?,
                superseded_correct_finding_ids_json: row
                    .try_get("superseded_correct_finding_ids_json")?,
                superseded_correct_finding_digests_json: row
                    .try_get("superseded_correct_finding_digests_json")?,
                replacement_human_finding_ids_json: row
                    .try_get("replacement_human_finding_ids_json")?,
                replacement_human_finding_digests_json: row
                    .try_get("replacement_human_finding_digests_json")?,
                replacement_correct_finding_ids_json: row
                    .try_get("replacement_correct_finding_ids_json")?,
                replacement_correct_finding_digests_json: row
                    .try_get("replacement_correct_finding_digests_json")?,
                superseded_options_json: row.try_get("superseded_options_json")?,
                replacement_options_json: row.try_get("replacement_options_json")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .transpose()
    }

    async fn bind_human_decision_resume_request(
        &self,
        id: &str,
        expected_version: i64,
        resume_request_id: &str,
        updated_at: &str,
    ) -> Result<HumanDecisionRequest> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = sqlx::query(
            "UPDATE human_decision_request SET resume_request_id = ?,
                version = version + 1, updated_at = ?
             WHERE id = ? AND version = ? AND state = 'answered' AND resume_request_id IS NULL",
        )
        .bind(resume_request_id)
        .bind(updated_at)
        .bind(id)
        .bind(expected_version)
        .execute(&mut *tx)
        .await
        .map_err(check_error)?;
        if updated.rows_affected() != 1 {
            return Err(stale_or_missing(&mut tx, id).await?);
        }
        let decision = get_decision_in_tx(&mut tx, id)
            .await?
            .ok_or(DbError::NotFound)?;
        tx.commit().await?;
        Ok(decision)
    }

    async fn get_human_decision_request(&self, id: &str) -> Result<Option<HumanDecisionRequest>> {
        sqlx::query("SELECT * FROM human_decision_request WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .map(map_human_decision_request)
            .transpose()
    }

    async fn get_human_decision_request_by_source(
        &self,
        source_kind: HumanDecisionSourceKind,
        source_id: &str,
        authorization_version: Option<i64>,
    ) -> Result<Option<HumanDecisionRequest>> {
        sqlx::query(
            "SELECT * FROM human_decision_request
             WHERE source_kind = ? AND source_id = ?
               AND COALESCE(authorization_version, 0) = COALESCE(?, 0)",
        )
        .bind(source_kind.to_string())
        .bind(source_id)
        .bind(authorization_version)
        .fetch_optional(&self.pool)
        .await?
        .map(map_human_decision_request)
        .transpose()
    }

    async fn list_human_decision_requests_by_task(
        &self,
        task_id: &str,
        state: Option<HumanDecisionState>,
        page: &PageRequest,
    ) -> Result<Page<HumanDecisionRequest>> {
        let offset = decode_offset(&page.cursor)?;
        let state = state.map(|state| state.to_string());
        let rows = sqlx::query(
            "SELECT * FROM human_decision_request
             WHERE task_id = ? AND (? IS NULL OR state = ?)
             ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?",
        )
        .bind(task_id)
        .bind(state.as_deref())
        .bind(state.as_deref())
        .bind(limit(page) + 1)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let items = rows
            .into_iter()
            .map(map_human_decision_request)
            .collect::<Result<Vec<_>>>()?;
        let total = if page.include_total {
            Some(
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM human_decision_request
                     WHERE task_id = ? AND (? IS NULL OR state = ?)",
                )
                .bind(task_id)
                .bind(state.as_deref())
                .bind(state.as_deref())
                .fetch_one(&self.pool)
                .await?,
            )
        } else {
            None
        };
        page_from_items(items, page, offset, total)
    }
}
