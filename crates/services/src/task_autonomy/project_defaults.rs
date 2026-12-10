use super::{validate_update, TaskAutonomyService};
use api_types::{TaskAutonomyLimits, UpdateTaskAutonomyLimitsRequest};
use db::{now_rfc3339, DomainEventRepo};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::{Result, ServiceError};

impl TaskAutonomyService {
    pub async fn project_defaults(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<TaskAutonomyLimits> {
        let allowed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM project p JOIN user u ON u.id=?
             WHERE p.id=? AND (p.owner_id IS NULL OR EXISTS(
             SELECT 1 FROM project_member m WHERE m.project_id=p.id AND m.user_id=u.id)))",
        )
        .bind(user_id)
        .bind(project_id)
        .fetch_one(self.db.pool())
        .await?;
        if !allowed {
            return Err(ServiceError::AuthorizationDenied {
                message: "Project membership is required".to_owned(),
            });
        }
        let row = sqlx::query("SELECT * FROM project_autonomy_defaults WHERE project_id=?")
            .bind(project_id)
            .fetch_one(self.db.pool())
            .await?;
        Ok(TaskAutonomyLimits {
            version: row.try_get("version")?,
            max_turns: row.try_get("max_turns")?,
            max_quality_requests: row.try_get("max_quality_requests")?,
            max_rework_rounds: row.try_get("max_rework_rounds")?,
            max_route_requests: row.try_get("max_route_requests")?,
        })
    }

    pub async fn update_project_defaults(
        &self,
        project_id: &str,
        user_id: &str,
        input: UpdateTaskAutonomyLimitsRequest,
    ) -> Result<TaskAutonomyLimits> {
        validate_update(&input)?;
        let digest = hex::encode(Sha256::digest(
            serde_json::to_vec(&(user_id, &input))
                .map_err(|error| ServiceError::invalid_operation(error.to_string()))?,
        ));
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let allowed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM project p JOIN project_member m ON m.project_id=p.id
             JOIN user u ON u.id=m.user_id WHERE p.id=? AND m.user_id=? AND m.role IN ('owner','admin'))",
        ).bind(project_id).bind(user_id).fetch_one(&mut *tx).await?;
        if !allowed {
            return Err(ServiceError::AuthorizationDenied {
                message:
                    "Only a current Project owner or administrator may change autonomy defaults"
                        .to_owned(),
            });
        }
        if let Some(row) = sqlx::query(
            "SELECT request_digest,response_json FROM project_autonomy_limit_receipt
             WHERE project_id=? AND idempotency_key=?",
        )
        .bind(project_id)
        .bind(&input.idempotency_key)
        .fetch_optional(&mut *tx)
        .await?
        {
            if row.try_get::<String, _>("request_digest")? != digest {
                return Err(db::DbError::IdempotencyConflict.into());
            }
            let result = serde_json::from_str(&row.try_get::<String, _>("response_json")?)
                .map_err(|error| ServiceError::invalid_operation(error.to_string()))?;
            tx.commit().await?;
            return Ok(result);
        }
        let now = now_rfc3339();
        let changed = sqlx::query(
            "UPDATE project_autonomy_defaults SET max_turns=?,max_quality_requests=?,
             max_rework_rounds=?,max_route_requests=?,version=version+1,updated_at=?
             WHERE project_id=? AND version=?",
        )
        .bind(input.limits.max_turns)
        .bind(input.limits.max_quality_requests)
        .bind(input.limits.max_rework_rounds)
        .bind(input.limits.max_route_requests)
        .bind(&now)
        .bind(project_id)
        .bind(input.expected_version)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(db::DbError::VersionConflict.into());
        }
        let result = TaskAutonomyLimits {
            version: input.expected_version + 1,
            ..input.limits
        };
        let response = serde_json::to_string(&result)
            .map_err(|error| ServiceError::invalid_operation(error.to_string()))?;
        sqlx::query("INSERT INTO project_autonomy_limit_receipt(project_id,idempotency_key,request_digest,response_json,created_at) VALUES(?,?,?,?,?)")
            .bind(project_id).bind(&input.idempotency_key).bind(&digest).bind(response).bind(&now)
            .execute(&mut *tx).await?;
        let event = DomainEventRepo::append_event_in_tx(&*self.db, &mut tx, &db::CreateDomainEvent {
            id: db::new_uuid_v4(), event_type: "project.autonomy_defaults_changed".to_owned(),
            entity_type: "project".to_owned(), entity_id: project_id.to_owned(),
            actor_type: "human".to_owned(), actor_id: Some(user_id.to_owned()),
            scope_type: "project".to_owned(), scope_id: project_id.to_owned(),
            correlation_id: project_id.to_owned(), causation_id: None, causation_depth: 0,
            dedupe_key: None,
            payload_json: serde_json::json!({"project_id":project_id,"limits":result,"reason":input.reason}).to_string(),
            created_at: now,
        }).await?;
        tx.commit().await?;
        crate::domain_event_service::DomainEventService::publish_committed_hint(
            &self.events,
            &event,
        );
        Ok(result)
    }
}
