//! Readiness only. Never run a command, read fixture contents or infer a credential.
use std::{collections::HashSet, path::Path};

use crate::{
    task_coordination::{CoordinationEnvelope, EnvelopeValidationCheck},
    Result, ServiceError,
};
use db::{SqliteDb, TaskCoordinationMode, TaskCoordinationRepo, WorkspaceRepo};

pub(crate) struct Missing {
    pub repo_id: String,
    pub key: String,
    pub code: &'static str,
    pub message: String,
}

pub(crate) fn valid(pin: &EnvelopeValidationCheck) -> bool {
    fn segment(s: &str) -> bool {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
    }
    fn unique(items: &[String]) -> bool {
        items.len() <= 8 && items.iter().collect::<HashSet<_>>().len() == items.len()
    }
    (pin.before_review || (pin.required_tools.is_empty() && pin.required_fixtures.is_empty()))
        && unique(&pin.required_tools)
        && unique(&pin.required_fixtures)
        && pin
            .required_tools
            .iter()
            .all(|t| t.len() <= 64 && segment(t))
        && pin
            .required_fixtures
            .iter()
            .all(|f| f.len() <= 240 && f.split('/').all(segment))
}

fn fixture_present(root: &Path, relative: &str) -> bool {
    let mut path = root.to_path_buf();
    if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let Ok(meta) = path.symlink_metadata() else {
            return false;
        };
        if parts.peek().is_none() {
            return meta.is_file();
        }
        if !meta.is_dir() {
            return false;
        }
    }
    false
}

async fn missing_input(
    db: &SqliteDb,
    task_id: &str,
    repo_id: &str,
    pin: &EnvelopeValidationCheck,
) -> Result<Option<(&'static str, String)>> {
    for tool in &pin.required_tools {
        // Ignore relative PATH entries. Never resolve a tool against repository content.
        let found = std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths)
                .filter(|dir| dir.is_absolute())
                .any(|dir| which::which(dir.join(tool)).is_ok())
        });
        if !found {
            return Ok(Some((
                "validation.missing_tool",
                format!("Make {tool} available on the Forge validation PATH."),
            )));
        }
    }
    if !pin.required_fixtures.is_empty() {
        let Some(workspace) = WorkspaceRepo::get_integration_by_task_repo(db, task_id, repo_id)
            .await?
            .filter(|w| w.status == db::WorkspaceStatus::Ready)
        else {
            return Ok(Some((
                "validation.workspace_pending",
                "Waiting for the integration workspace.".to_owned(),
            )));
        };
        for file in &pin.required_fixtures {
            if !fixture_present(Path::new(&workspace.worktree_path), file) {
                return Ok(Some(("validation.missing_fixture",format!("Provide the existing input file {file} in the integration workspace (no symlinks)."))));
            }
        }
    }
    Ok(None)
}

pub(crate) async fn inspect(db: &SqliteDb, task_id: &str) -> Result<Vec<Missing>> {
    let mut missing = Vec::new();
    let Some(c) = TaskCoordinationRepo::get_task_coordination(db, task_id)
        .await?
        .filter(|c| {
            c.revoked_at.is_none()
                && c.mode != TaskCoordinationMode::Manual
                && c.envelope_json.contains("before_review")
        })
    else {
        return Ok(missing);
    };
    let envelope: CoordinationEnvelope = serde_json::from_str(&c.envelope_json)
        .map_err(|_| ServiceError::invalid_operation("Cannot read validation prerequisites"))?;
    for pin in envelope
        .validation_checks
        .iter()
        .filter(|pin| pin.before_review)
    {
        let scopes = sqlx::query_as::<_, (String,bool)>(
            "SELECT tr.repo_id, (c.authorization_version=? AND c.team_stale=0 AND c.revoked_at IS NULL
               AND c.mode<>'manual' AND d.state='active' AND d.definition_digest=? AND d.check_key=?
               AND EXISTS (SELECT 1 FROM project_member m WHERE m.project_id=t.project_id
                           AND m.user_id=c.requested_by AND m.role IN ('owner','admin'))) IS TRUE
             FROM task_coordination c JOIN task t ON t.id=c.task_id
             JOIN task_repository tr ON tr.task_id=t.id AND tr.role IN ('primary','affected')
             LEFT JOIN validation_check_definition d ON d.id=? AND d.project_id=t.project_id
             WHERE t.id=? AND (d.repo_id IS NULL OR d.repo_id=tr.repo_id)")
            .bind(c.authorization_version).bind(&pin.definition_digest).bind(&pin.check_key)
            .bind(&pin.definition_id).bind(task_id).fetch_all(db.pool()).await?;
        for (repo_id, authorized) in scopes {
            let issue = if authorized && valid(pin) {
                missing_input(db, task_id, &repo_id, pin).await?
            } else {
                Some(("validation.check_authority","An owner or administrator must verify the team and active check version before authorizing it again.".to_owned()))
            };
            if let Some((code, detail)) = issue {
                missing.push(Missing {
                    repo_id,
                    key: pin.check_key.clone(),
                    code,
                    message: format!("{} · {detail}", pin.check_key),
                });
            }
        }
    }
    Ok(missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn p0_prerequisite_scope_and_legacy_serialization() {
        let legacy = serde_json::json!({"check_key":"guard","definition_digest":"f".repeat(64),"trigger":"after_integration"});
        let mut pin: EnvelopeValidationCheck = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(&pin).unwrap(), legacy);
        pin.required_tools = vec!["python3.12".into()];
        assert!(!valid(&pin));
        pin.before_review = true;
        pin.required_fixtures = vec!["tests/fixtures/good.json".into()];
        assert!(valid(&pin));
        for bad in [
            "../bad",
            "/tmp/bad",
            "a//b",
            ".git/config",
            "a\\b",
            "a/.env",
            "a/*",
            "test;id",
        ] {
            pin.required_fixtures = vec![bad.into()];
            assert!(!valid(&pin));
        }
        pin.required_fixtures.clear();
        for bad in ["git add", "/bin/sh", "-V", "$(id)"] {
            pin.required_tools = vec![bad.into()];
            assert!(!valid(&pin));
        }
        pin.required_tools = vec!["git".into(); 2];
        assert!(!valid(&pin));
    }

    #[cfg(unix)]
    #[test]
    fn p0_fixture_rejects_symlink_components() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("file"), b"fixture").unwrap();
        std::os::unix::fs::symlink(root, root.join("escape")).unwrap();
        std::os::unix::fs::symlink(root.join("file"), root.join("link")).unwrap();
        assert!(fixture_present(root, "file"));
        assert!(!fixture_present(root, "escape/file"));
        assert!(!fixture_present(root, "link"));
    }
}
