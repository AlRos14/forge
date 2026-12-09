use api_types::{
    ExecutionAvailabilityRetryResponse, ExecutionResponse, RetryExecutionAvailabilityRequest,
};
use axum::{
    extract::{Path, State},
    Json,
};
use db::ExecutionRepo;

use crate::{
    errors::{ApiError, ApiResult},
    routes::{auth::AuthenticatedUser, execution_response_with_usage, tasks},
    state::AppState,
};

pub async fn get_retry(
    State(state): State<AppState>,
    Path(id): Path<String>,
    user: AuthenticatedUser,
) -> ApiResult<Json<ExecutionAvailabilityRetryResponse>> {
    let execution = ExecutionRepo::get_by_id(&*state.db, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("execution", id.clone()))?;
    tasks::require_task_visible(&state, &execution.task_id, &user).await?;
    Ok(Json(
        state
            .task_service
            .execution_availability_retry(&id, &user.user_id)
            .await?,
    ))
}

pub async fn retry(
    State(state): State<AppState>,
    Path(id): Path<String>,
    user: AuthenticatedUser,
    Json(request): Json<RetryExecutionAvailabilityRequest>,
) -> ApiResult<Json<ExecutionResponse>> {
    let execution = ExecutionRepo::get_by_id(&*state.db, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("execution", id.clone()))?;
    tasks::require_task_mutable(&state, &execution.task_id, &user).await?;
    if let Some(agent_id) = execution.agent_id.as_deref() {
        services::agent_service::require_agent_account(&state.db, agent_id, &user.user_id).await?;
    }
    let launched = state
        .task_service
        .retry_execution_availability(&id, &user.user_id, request)
        .await?;
    if !launched.idempotent_replay {
        state
            .task_service
            .start_execution(launched.execution.id.clone())
            .await?;
    }
    Ok(Json(
        execution_response_with_usage(&state.db, launched.execution).await?,
    ))
}
