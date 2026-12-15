mod common;

use api_types::{ReviewContextResponse, TaskAutonomyLimits, TaskResponse};
use axum::http::{Method, StatusCode};
use common::{create_project_and_repo, json_request, setup_git_repo, test_app, TestDir};
use serde_json::{json, Value};

#[tokio::test]
async fn project_defaults_apply_only_to_future_tasks_and_preserve_usage() {
    let repo = TestDir::new("ui-defaults-repo");
    let source = setup_git_repo(repo.path());
    let root = TestDir::new("ui-defaults-workspaces");
    let harness = test_app(root.path(), "ui-defaults").await;
    let (project_id, _) = create_project_and_repo(&harness.app, "UI defaults", &source).await;
    let create_uri = format!("/api/v1/projects/{project_id}/tasks");
    let before: TaskResponse = json_request(
        &harness.app,
        Method::POST,
        &create_uri,
        json!({"title":"Before default change"}),
        StatusCode::OK,
    )
    .await;
    let defaults_uri = format!("/api/v1/projects/{project_id}/autonomy-defaults");
    let initial: TaskAutonomyLimits = json_request(
        &harness.app,
        Method::GET,
        &defaults_uri,
        json!({}),
        StatusCode::OK,
    )
    .await;
    assert_eq!((initial.max_turns, initial.max_rework_rounds), (768, 128));
    sqlx::query("UPDATE task_coordination SET turn_count=7 WHERE task_id=?")
        .bind(&before.id)
        .execute(harness.state.db.pool())
        .await
        .unwrap();
    let mut next = initial.clone();
    next.max_turns = 832;
    next.max_rework_rounds = 144;
    let body = json!({"expected_version":initial.version,"limits":next,"reason":"Longer future Tasks","idempotency_key":"defaults-1"});
    let changed: TaskAutonomyLimits = json_request(
        &harness.app,
        Method::PUT,
        &defaults_uri,
        body.clone(),
        StatusCode::OK,
    )
    .await;
    let replay: TaskAutonomyLimits = json_request(
        &harness.app,
        Method::PUT,
        &defaults_uri,
        body.clone(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(changed, replay);
    let mut stale = body;
    stale["idempotency_key"] = json!("defaults-stale");
    let _: Value = json_request(
        &harness.app,
        Method::PUT,
        &defaults_uri,
        stale,
        StatusCode::CONFLICT,
    )
    .await;
    let after: TaskResponse = json_request(
        &harness.app,
        Method::POST,
        &create_uri,
        json!({"title":"After default change"}),
        StatusCode::OK,
    )
    .await;
    for (task, turns, rounds) in [(&before, 768, 128), (&after, 832, 144)] {
        let limits: TaskAutonomyLimits = json_request(
            &harness.app,
            Method::GET,
            &format!("/api/v1/tasks/{}/coordination/limits", task.id),
            json!({}),
            StatusCode::OK,
        )
        .await;
        assert_eq!(
            (limits.max_turns, limits.max_rework_rounds),
            (turns, rounds)
        );
    }
    let usage: Value = json_request(
        &harness.app,
        Method::GET,
        &format!("/api/v1/tasks/{}/coordination/usage", before.id),
        json!({}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(usage["coordinator_turns_used"], 7);
}

#[tokio::test]
async fn human_review_context_is_versioned_bounded_replay_safe_and_not_a_report() {
    let repo = TestDir::new("ui-context-repo");
    let source = setup_git_repo(repo.path());
    let root = TestDir::new("ui-context-workspaces");
    let harness = test_app(root.path(), "ui-context").await;
    let (project_id, repo_id) = create_project_and_repo(&harness.app, "UI context", &source).await;
    let task: TaskResponse = json_request(
        &harness.app,
        Method::POST,
        &format!("/api/v1/projects/{project_id}/tasks"),
        json!({"title":"Review with evidence"}),
        StatusCode::OK,
    )
    .await;
    let uri = format!("/api/v1/tasks/{}/review-context", task.id);
    let empty: ReviewContextResponse =
        json_request(&harness.app, Method::GET, &uri, json!({}), StatusCode::OK).await;
    assert_eq!(empty.revision, 0);
    let body = json!({"expected_revision":0,"entries":[{"title":"Identity evidence","repo_id":repo_id,"media_asset_id":null,"content":"Human-supplied excerpt, independently verify"}],"idempotency_key":"context-1"});
    let saved: ReviewContextResponse = json_request(
        &harness.app,
        Method::PUT,
        &uri,
        body.clone(),
        StatusCode::OK,
    )
    .await;
    let replay: ReviewContextResponse = json_request(
        &harness.app,
        Method::PUT,
        &uri,
        body.clone(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(saved, replay);
    assert_eq!(saved.revision, 1);
    assert_eq!(saved.digest.len(), 64);
    let mut stale = body.clone();
    stale["idempotency_key"] = json!("context-stale");
    let _: Value = json_request(&harness.app, Method::PUT, &uri, stale, StatusCode::CONFLICT).await;
    let mut foreign = body.clone();
    foreign["expected_revision"] = json!(1);
    foreign["idempotency_key"] = json!("context-foreign");
    foreign["entries"][0]["repo_id"] = json!("outside-task");
    let _: Value = json_request(
        &harness.app,
        Method::PUT,
        &uri,
        foreign,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let oversized = json!({"expected_revision":1,"entries":[{"title":"Too large","repo_id":null,"media_asset_id":null,"content":"x".repeat(65*1024)}],"idempotency_key":"oversized"});
    let _: Value = json_request(
        &harness.app,
        Method::PUT,
        &uri,
        oversized,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let immutable = sqlx::query("UPDATE task_review_context SET content_json='[]' WHERE task_id=?")
        .bind(&task.id)
        .execute(harness.state.db.pool())
        .await;
    assert!(immutable.is_err());
    let reports: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM review_range_report WHERE task_id=?")
            .bind(&task.id)
            .fetch_one(harness.state.db.pool())
            .await
            .unwrap();
    assert_eq!(reports, 0);
    let _:Value=json_request(&harness.app,Method::POST,&format!("/api/v1/tasks/{}/coordination/requests/missing/saved-effects",task.id),json!({"expected_task_version":task.version,"expected_request_version":1,"expected_limits_version":1,"idempotency_key":"no-output","reason":"Missing output cannot retry"}),StatusCode::NOT_FOUND).await;
}
