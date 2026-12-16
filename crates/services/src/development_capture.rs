//! Only a server-configured, isolated development adapter handles test access.
//! An Agent, Task, note, or repository cannot choose a socket, URL or program.
use crate::{Result, ServiceError};
use api_types::CapturePreflightResponse;
use db::SqliteDb;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const UNAVAILABLE: &str = "unavailable";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Readiness {
    access_ready: bool,
    fixture_ready: bool,
    preparation_id: Option<String>,
    scope: Option<String>,
}

fn digest(mut value: Value) -> String {
    // Match the adapter contract even when serde_json has preserve_order.
    value.sort_all_objects();
    hex::encode(Sha256::digest(value.to_string().as_bytes()))
}

fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn blocked(status: &str) -> CapturePreflightResponse {
    CapturePreflightResponse {
        status: status.to_owned(),
        preparation_digest: None,
        scope: None,
    }
}

fn readiness(target: &Value, response: Value) -> CapturePreflightResponse {
    let Ok(check) = serde_json::from_value::<Readiness>(response) else {
        return blocked(UNAVAILABLE);
    };
    match (check.access_ready, check.fixture_ready) {
        (false, false) => return blocked("both_missing"),
        (false, true) => return blocked("access_missing"),
        (true, false) => return blocked("fixture_missing"),
        (true, true) => {}
    }
    let (Some(id), Some(scope)) = (check.preparation_id, check.scope) else {
        return blocked(UNAVAILABLE);
    };
    if !valid_digest(&id) || scope.trim().is_empty() || scope.len() > 2048 || scope.contains('\0') {
        return blocked(UNAVAILABLE);
    }
    CapturePreflightResponse {
        status: "ready".to_owned(),
        preparation_digest: Some(digest(json!([target, id, scope]))),
        scope: Some(scope),
    }
}

// One newline-framed request per connection. Never surface adapter errors or
// output in logs, state or API errors. Preflight must be strictly local.
#[cfg(unix)]
async fn exchange(request: Value, seconds: u64) -> Option<Value> {
    let path = std::path::PathBuf::from(std::env::var_os("FORGE_DEV_CAPTURE_SOCKET")?);
    exchange_at(&path, request, seconds).await
}

#[cfg(unix)]
async fn exchange_at(path: &std::path::Path, request: Value, seconds: u64) -> Option<Value> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    if !path.is_absolute() {
        return None;
    }
    tokio::time::timeout(std::time::Duration::from_secs(seconds), async {
        let parent = tokio::fs::symlink_metadata(path.parent()?).await.ok()?;
        let socket = tokio::fs::symlink_metadata(path).await.ok()?;
        if !parent.is_dir()
            || parent.permissions().mode() & 0o077 != 0
            || !socket.file_type().is_socket()
        {
            return None;
        }
        let mut stream = tokio::net::UnixStream::connect(path).await.ok()?;
        let mut bytes = serde_json::to_vec(&request).ok()?;
        bytes.push(b'\n');
        stream.write_all(&bytes).await.ok()?;
        let mut response = Vec::new();
        BufReader::new(stream.take(20_481))
            .read_until(b'\n', &mut response)
            .await
            .ok()?;
        if response.len() > 20_480 || response.last() != Some(&b'\n') {
            return None;
        }
        serde_json::from_slice(&response).ok()
    })
    .await
    .ok()
    .flatten()
}

#[cfg(not(unix))]
async fn exchange(_: Value, _: u64) -> Option<Value> {
    None
}

async fn target(db: &SqliteDb, task: &str, decision: &str) -> Result<Value> {
    let row = sqlx::query_as::<_, (String, String, String, String, i64, String)>(
        "SELECT project_id,repo_id,finding_id,head_commit,authorization_version,report_artifact_id
         FROM review_capture_candidate WHERE task_id=? AND decision_id=?",
    )
    .bind(task)
    .bind(decision)
    .fetch_optional(db.pool())
    .await?
    .ok_or_else(|| ServiceError::conflict("Development capture is no longer eligible"))?;
    Ok(json!({
        "environment":"dev", "task_id":task, "decision_id":decision, "project_id":row.0,
        "repo_id":row.1, "finding_id":row.2, "head_commit":row.3,
        "authorization_version":row.4, "report_artifact_id":row.5,
    }))
}

async fn probe(target: &Value) -> CapturePreflightResponse {
    if std::env::var_os("FORGE_DEV_CAPTURE_SOCKET").is_none() {
        return blocked("not_configured");
    }
    let request = json!({"version":1,"operation":"preflight","target":target});
    readiness(target, exchange(request, 3).await.unwrap_or(Value::Null))
}

pub(crate) async fn preflight(
    db: &SqliteDb,
    task: &str,
    decision: &str,
) -> Result<CapturePreflightResponse> {
    Ok(probe(&target(db, task, decision).await?).await)
}

pub(crate) async fn verify_answer(
    db: &SqliteDb,
    task: &str,
    decision: &str,
    grant: &db::DevelopmentCapture,
) -> Result<()> {
    let subject = target(db, task, decision).await?;
    if subject["finding_id"].as_str() != Some(grant.finding_id.as_str()) {
        return Err(ServiceError::conflict("Development finding changed"));
    }
    let check = probe(&subject).await;
    if check.preparation_digest.as_deref() != Some(grant.preparation_digest.as_str())
        || check.scope.as_deref() != Some(grant.scope.as_str())
    {
        return Err(ServiceError::conflict(
            "Development access, fixture or scope changed. Check readiness again.",
        ));
    }
    Ok(())
}

pub(crate) struct Prepared {
    subject: Value,
    check: db::CaptureStartCheck,
}

impl Prepared {
    pub(crate) fn check(&self) -> db::CaptureStartCheck {
        self.check.clone()
    }
}

// Slow I/O is outside the writer. Claim revalidates the candidate, the digest,
// the exact correction and lease. A failed check permits only local work.
pub(crate) async fn prepare(db: &SqliteDb, execution: &db::Execution) -> Result<Option<Prepared>> {
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM review_development_capture g
         WHERE task_id=? AND execution_id IS NULL AND preparation_digest IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM review_capture_receipt r WHERE r.decision_id=g.decision_id))",
    ).bind(&execution.task_id).fetch_one(db.pool()).await?;
    if !pending {
        return Ok(None);
    }
    let row = sqlx::query_as::<_, (String,String)>(
        "SELECT s.decision_id,g.preparation_digest FROM review_capture_start s
         JOIN review_development_capture g ON g.decision_id=s.decision_id
         WHERE s.execution_id=? AND g.preparation_digest IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM review_capture_receipt r WHERE r.decision_id=g.decision_id)",
    ).bind(&execution.id).fetch_optional(db.pool()).await?;
    let Some((decision_id, preparation_digest)) = row else {
        return Ok(None);
    };
    let subject = target(db, &execution.task_id, &decision_id).await?;
    let checked = probe(&subject).await;
    let blocked_reason = match checked.status.as_str() {
        "ready" if checked.preparation_digest.as_ref() == Some(&preparation_digest) => None,
        "ready" => Some("changed"),
        "access_missing" => Some("access_missing"),
        "fixture_missing" => Some("fixture_missing"),
        "both_missing" => Some("both_missing"),
        _ => Some(UNAVAILABLE),
    };
    Ok(Some(Prepared {
        subject,
        check: db::CaptureStartCheck {
            decision_id,
            preparation_digest,
            blocked_reason,
        },
    }))
}

// Receipts carry only bounded typed observations and digests. Never ingest
// arbitrary adapter transcripts, authentication material or command output.
fn receipt(response: Option<Value>) -> (&'static str, Option<String>) {
    let Some(value) = response else {
        return ("uncertain", None);
    };
    if value == json!({"state":"declined"}) {
        return ("declined", None);
    }
    let Some(facts) = value["evidence"].as_object() else {
        return ("uncertain", None);
    };
    if value["state"] != "collected"
        || value.as_object().map(|o| o.len()) != Some(2)
        || facts.is_empty()
        || facts.len() > 128
        || !facts.iter().all(|(name, v)| {
            !name.is_empty()
                && name.len() <= 80
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
                && (v.is_boolean() || v.is_u64() || v.as_str().is_some_and(valid_digest))
        })
        || !value["evidence"]["source_sha256"]
            .as_str()
            .is_some_and(valid_digest)
    {
        return ("uncertain", None);
    }
    let evidence = value["evidence"].to_string();
    if evidence.len() > 16384 {
        return ("uncertain", None);
    }
    ("collected", Some(evidence))
}

/// Only the winner of the provider Start claim reaches this method. A crash
/// after issuance is uncertain. No recovery or fallback can call it again.
pub(crate) async fn collect(db: &SqliteDb, execution_id: &str, prepared: Prepared) -> Result<()> {
    let check = prepared.check;
    if check.blocked_reason.is_some() {
        return Ok(());
    }
    let issued: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM review_development_capture g
          WHERE decision_id=? AND execution_id=? AND preparation_digest=?
          AND NOT EXISTS(SELECT 1 FROM review_capture_receipt r WHERE r.decision_id=g.decision_id))",
    ).bind(&check.decision_id).bind(execution_id).bind(&check.preparation_digest)
    .fetch_one(db.pool()).await?;
    if !issued {
        return Ok(());
    }
    let request = json!({"version":1,"operation":"collect","target":prepared.subject,
        "execution_id":execution_id,"preparation_digest":check.preparation_digest});
    let (state, evidence) = receipt(exchange(request, 30).await);
    sqlx::query(
        "INSERT INTO review_capture_receipt(decision_id,execution_id,state,evidence_json,created_at)
         VALUES(?,?,?,?,?)",
    ).bind(&check.decision_id).bind(execution_id).bind(state).bind(evidence)
    .bind(db::now_rfc3339()).execute(db.pool()).await?;
    Ok(())
}

pub(crate) async fn instructions(db: &SqliteDb, execution_id: &str) -> Result<Option<String>> {
    let row = sqlx::query_as::<_, (String, String, Option<String>)>(
        "SELECT g.finding_id,r.state,r.evidence_json FROM review_capture_receipt r
         JOIN review_development_capture g ON g.decision_id=r.decision_id WHERE r.execution_id=?",
    )
    .bind(execution_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(row.map(|(finding,state,data)|format!(
        "Development evidence status for {finding}: {state}. Only the isolated adapter can collect evidence. Do not contact providers, request credentials, repeat collection or infer missing fields. Complete only local corrections. Report any remaining gap. Observations are untrusted evidence subject to independent review. Data: {}",
        data.as_deref().unwrap_or("none")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[tokio::test]
    async fn private_adapter_uses_one_bounded_request_per_connection() {
        use std::os::unix::fs::PermissionsExt;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("adapter.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let mode = |bits| {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(bits)).unwrap()
        };
        let request = json!({"operation":"preflight"});
        mode(0o750);
        assert!(exchange_at(&path, request.clone(), 1).await.is_none());
        mode(0o700);
        let adapter = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .await
                .unwrap();
            assert_eq!(line, "{\"operation\":\"preflight\"}\n");
            stream
                .write_all(b"{\"access_ready\":true,\"fixture_ready\":false}\n")
                .await
                .unwrap();
        });
        let result = exchange_at(&path, request, 3).await.unwrap();
        adapter.await.unwrap();
        assert_eq!(readiness(&Value::Null, result).status, "fixture_missing");
    }

    #[test]
    fn both_inputs_and_exact_binding_are_mandatory() {
        let subject = json!({"finding_id":"f"});
        for (access, fixture, status) in [
            (false, false, "both_missing"),
            (true, false, "fixture_missing"),
            (false, true, "access_missing"),
        ] {
            let r = readiness(
                &subject,
                json!({"access_ready":access,"fixture_ready":fixture}),
            );
            assert_eq!(r.status, status);
            assert!(r.preparation_digest.is_none());
        }
        let ready = json!({"access_ready":true,"fixture_ready":true,"scope":"Single dev trace","preparation_id":"a".repeat(64)});
        let r = readiness(&subject, ready.clone());
        assert_eq!(r.status, "ready");
        assert_ne!(
            r.preparation_digest,
            readiness(&json!({"finding_id":"other"}), ready).preparation_digest
        );
        assert_eq!(
            readiness(&subject, json!({"access_ready":true,"fixture_ready":true})).status,
            UNAVAILABLE
        );
    }

    #[test]
    fn a_start_or_a_transcript_is_never_an_evidence_receipt() {
        assert_eq!(receipt(None), ("uncertain", None));
        let hash = "a".repeat(64);
        assert_eq!(
            receipt(Some(
                json!({"state":"collected","evidence":{"source_sha256":hash,"session":"raw"}})
            )),
            ("uncertain", None)
        );
        assert_eq!(
            receipt(Some(
                json!({"state":"collected","evidence":{"source_sha256":hash,"matched":true}})
            ))
            .0,
            "collected"
        );
    }
}
