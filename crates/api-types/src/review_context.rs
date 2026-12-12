use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct ReviewContextEntry {
    pub title: String,
    pub repo_id: Option<String>,
    pub media_asset_id: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[ts(export)]
pub struct ReviewContextResponse {
    pub task_id: String,
    #[ts(type = "number")]
    pub revision: i64,
    pub digest: String,
    pub entries: Vec<ReviewContextEntry>,
    pub media_checksums: std::collections::BTreeMap<String, String>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct UpdateReviewContextRequest {
    #[ts(type = "number")]
    pub expected_revision: i64,
    pub entries: Vec<ReviewContextEntry>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[ts(export)]
pub struct PrActionPreview {
    pub action_id: String,
    #[ts(type = "number")]
    pub action_version: i64,
    pub repo_id: String,
    pub remote_repository: String,
    pub kind: String,
    pub subject_commit_sha: Option<String>,
    pub expected_remote_head_sha: Option<String>,
    pub content: String,
    pub content_digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[ts(export)]
pub struct RetryExhaustionResponse {
    pub id: String,
    pub failure_kind: String,
    pub failure_ref: String,
    #[ts(type = "number")]
    pub task_version: i64,
    pub action: String,
    pub policy_ref: String,
    #[ts(type = "number")]
    pub policy_version: i64,
    pub policy_digest: String,
    pub proposal_id: Option<String>,
    #[ts(type = "number | null")]
    pub proposal_version: Option<i64>,
    pub decision_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct ApplyRetryOverrideRequest {
    pub decision_id: String,
}
