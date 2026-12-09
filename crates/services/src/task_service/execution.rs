use super::*;
use crate::agent_capacity::count_running_executions;
use db::{
    ExecutionUsageRepo, TaskRepo, UpdateTask, WorkUnitRepo, WorkUnitStatus, WorkUnitWorkspaceRepo,
    WorkspaceRepo, WorkspaceScopeKind, WorkspaceStatus,
};

mod failure_annotations;
mod follow_up;
mod guards;
mod launch;
mod recovery;
mod runner;

pub(crate) fn should_block_task_for_failed_execution(execution: &Execution) -> bool {
    matches!(
        execution.role.as_str(),
        "interactive" | "executor" | "implementer" | "coder" | "worker"
    )
}

/// Confirm that a historical Execution still names its exact target WorkUnit
/// and its exact ready WorkUnit Workspace or WorkspaceGroup. A Task-scoped
/// Workspace is never substituted for a missing WorkUnit link.
pub(crate) async fn has_exact_work_unit_target(
    db: &db::SqliteDb,
    task_id: &str,
    execution: &Execution,
) -> Result<bool> {
    if execution.task_id != task_id {
        return Ok(false);
    }
    let Some(work_unit_id) = execution.work_unit_id.as_deref() else {
        return Ok(false);
    };
    let Some(work_unit) = WorkUnitRepo::get_by_id(db, work_unit_id).await? else {
        return Ok(false);
    };
    if work_unit.task_id != task_id
        || work_unit.status != WorkUnitStatus::Open
        || execution.work_unit_version != Some(work_unit.version)
        || work_unit.role != execution.role
        || work_unit.assigned_actor.as_ref() != execution.actor_ref().as_ref()
    {
        return Ok(false);
    }
    match execution.actor_ref() {
        Some(db::ActorRef::Agent(agent_id))
            if execution.agent_id.as_deref() == Some(agent_id.as_str()) => {}
        Some(db::ActorRef::Human(_)) if execution.agent_id.is_none() => {}
        _ => return Ok(false),
    }
    if let Some(workspace_id) = execution.workspace_id.as_deref() {
        let Some(workspace) = WorkspaceRepo::get_by_id(db, workspace_id).await? else {
            return Ok(false);
        };
        let Some(scope) = WorkUnitWorkspaceRepo::get_scope_by_id(db, workspace_id).await? else {
            return Ok(false);
        };
        Ok(workspace.task_id == task_id
            && workspace.status == WorkspaceStatus::Ready
            && scope.task_id == task_id
            && scope.kind == WorkspaceScopeKind::WorkUnit
            && scope.work_unit_id.as_deref() == Some(work_unit_id))
    } else if let Some(group) = WorkspaceRepo::get_group_by_work_unit_id(db, work_unit_id).await? {
        if group.task_id != task_id || group.work_unit_id != work_unit_id {
            return Ok(false);
        }
        let workspaces = WorkUnitWorkspaceRepo::list_by_work_unit_id(db, work_unit_id).await?;
        if workspaces.is_empty() {
            return Ok(false);
        }

        let selected_repository_ids = WorkUnitRepo::list_repository_ids(db, work_unit_id).await?;
        let task_repositories = TaskRepo::list_repositories(db, task_id).await?;
        let role_name = db::canonical_task_role_name(&work_unit.role);
        let formal_review = if let Some(role_name) = role_name {
            if let Some(task_role) =
                db::TaskRoleRepo::get_by_task_and_role(db, task_id, &role_name).await?
            {
                crate::role_capabilities::current_task_role_has_capability(
                    db,
                    &task_role.id,
                    api_types::TaskRoleCapability::FormalReview,
                )
                .await?
            } else {
                false
            }
        } else {
            false
        };
        let expected_repo_ids = if formal_review {
            crate::work_unit_service::range_review::review_group_repository_ids(db, work_unit_id)
                .await?
        } else if work_unit.requires_integration {
            task_repositories
                .iter()
                .filter(|repository| {
                    repository.role == db::TaskRepositoryRole::Context
                        || (matches!(
                            repository.role,
                            db::TaskRepositoryRole::Primary | db::TaskRepositoryRole::Affected
                        ) && (selected_repository_ids.is_empty()
                            || selected_repository_ids.contains(&repository.repo_id)))
                })
                .map(|repository| repository.repo_id.clone())
                .collect::<std::collections::HashSet<_>>()
        } else {
            return Ok(false);
        };
        if expected_repo_ids.is_empty() || workspaces.len() != expected_repo_ids.len() {
            return Ok(false);
        }

        let mut workspace_ids_by_repo = std::collections::HashMap::new();
        for workspace in &workspaces {
            let Some(scope) = WorkUnitWorkspaceRepo::get_scope_by_id(db, &workspace.id).await?
            else {
                return Ok(false);
            };
            if !expected_repo_ids.contains(&workspace.repo_id)
                || workspace.task_id != task_id
                || workspace.status != WorkspaceStatus::Ready
                || scope.task_id != task_id
                || scope.kind != WorkspaceScopeKind::WorkUnit
                || scope.work_unit_id.as_deref() != Some(work_unit_id)
                || scope.workspace_group_id.as_deref() != Some(group.id.as_str())
                || workspace_ids_by_repo
                    .insert(workspace.repo_id.as_str(), workspace.id.as_str())
                    .is_some()
            {
                return Ok(false);
            }
        }

        let repository_results =
            db::ExecutionRepo::list_repository_results(db, &execution.id).await?;
        if !repository_results.is_empty() {
            if formal_review {
                return Ok(false);
            }
            let expected_result_ids = task_repositories
                .iter()
                .filter(|repository| {
                    matches!(
                        repository.role,
                        db::TaskRepositoryRole::Primary | db::TaskRepositoryRole::Affected
                    ) && (selected_repository_ids.is_empty()
                        || selected_repository_ids.contains(&repository.repo_id))
                })
                .map(|repository| repository.repo_id.clone())
                .collect::<std::collections::HashSet<_>>();
            if repository_results.len() != expected_result_ids.len() {
                return Ok(false);
            }
            for result in &repository_results {
                let workspace = workspaces
                    .iter()
                    .find(|workspace| workspace.id == result.workspace_id);
                if result.execution_id != execution.id
                    || result.task_id != task_id
                    || !expected_result_ids.contains(&result.repo_id)
                    || workspace_ids_by_repo.get(result.repo_id.as_str()).copied()
                        != Some(result.workspace_id.as_str())
                    || workspace.is_none_or(|workspace| {
                        result.before_sha.as_deref() != workspace.before_sha.as_deref()
                    })
                    || result.after_sha.is_none()
                    || result.snapshot_digest.is_none()
                {
                    return Ok(false);
                }
            }
        } else if work_unit.requires_integration
            && !formal_review
            && execution.status == ExecutionStatus::Completed
        {
            return Ok(false);
        }
        Ok(true)
    } else if work_unit.requires_integration
        || crate::work_unit_service::range_review::frozen_range(db, work_unit_id)
            .await?
            .is_some()
    {
        Ok(false)
    } else {
        Ok(execution.workspace_id.is_none()
            && WorkUnitWorkspaceRepo::list_by_work_unit_id(db, work_unit_id)
                .await?
                .is_empty())
    }
}

/// Resolve generic continuity only through the Execution's explicit
/// HarnessSession reference. Legacy external session identifiers are retained
/// as historical provenance and never authorize Resume.
pub async fn resumable_external_session(
    db: &SqliteDb,
    execution: &Execution,
    expected_agent_id: Option<&str>,
    workspace_id: Option<&str>,
) -> Result<Option<String>> {
    if ExecutionRepo::has_historical_session_ambiguity(db, &execution.id).await? {
        // Contradictory historical evidence is never resumable, even if a
        // generic reference was attached by an earlier/incomplete rollout.
        // Keep this guard in the common authority path so all consumers fail
        // closed consistently.
        return Ok(None);
    }

    let Some(harness_session_id) = execution.harness_session_id.as_deref() else {
        return Ok(None);
    };
    let Some(session) = HarnessSessionRepo::get_by_id(db, harness_session_id).await? else {
        return Ok(None);
    };
    let Some(agent) = AgentRepo::get_by_id(db, &session.agent_id).await? else {
        return Ok(None);
    };
    if !harness_session_identity_matches_snapshot(
        &agent.executor_type,
        &agent.config_json,
        agent.credential_ref.as_deref(),
        &session.harness_kind,
        &session.profile_snapshot_json,
    ) || !harness_identity_matches_snapshot(
        &agent.executor_type,
        &agent.config_json,
        agent.credential_ref.as_deref(),
        execution.executor_config_snapshot_json.as_deref(),
    ) {
        // Historical fallback winners may have written a session under an
        // Agent whose primary harness/account identity did not match the
        // actual candidate. Keep that history, but do not resume it under the
        // current Agent identity.
        return Ok(None);
    }
    let execution_harness_kind = execution
        .executor_config_snapshot_json
        .as_deref()
        .and_then(|snapshot| serde_json::from_str::<Value>(snapshot).ok())
        .and_then(|snapshot| {
            snapshot
                .get("executor_type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        });
    if !matches!(&session.status, HarnessSessionStatus::Active)
        || !session
            .external_session_id
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        || !matches!(
            execution.actor_ref(),
            Some(db::ActorRef::Agent(ref agent_id)) if agent_id == &session.agent_id
        )
        || expected_agent_id.is_some_and(|agent_id| session.agent_id != agent_id)
        || execution_harness_kind
            .as_deref()
            .is_some_and(|harness_kind| harness_kind != session.harness_kind)
        || (session.workspace_id.is_some() && session.workspace_id.as_deref() != workspace_id)
    {
        return Ok(None);
    }
    if !harness_session_resume_is_available(&session) {
        return Ok(None);
    }
    Ok(session.external_session_id)
}

/// The typed availability continuation may inherit only a genuinely usable
/// native session. A pending row without a native identity is the known-safe
/// shape written before a provider Start failed, so the child must Start a new
/// session instead of resuming or inheriting it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExecutorUnavailableSessionContinuation {
    Fresh,
    Resume(Box<HarnessSession>),
}

pub(crate) async fn executor_unavailable_continuation_session(
    db: &SqliteDb,
    execution: &Execution,
    expected_agent_id: &str,
    workspace_id: Option<&str>,
) -> Result<ExecutorUnavailableSessionContinuation> {
    if ExecutionRepo::has_historical_session_ambiguity(db, &execution.id).await? {
        return Err(ServiceError::invalid_operation(
            "executor availability continuation has ambiguous historical HarnessSession evidence",
        ));
    }
    let Some(harness_session_id) = execution.harness_session_id.as_deref() else {
        return Ok(ExecutorUnavailableSessionContinuation::Fresh);
    };
    let Some(session) = HarnessSessionRepo::get_by_id(db, harness_session_id).await? else {
        return Err(ServiceError::invalid_operation(
            "executor availability continuation HarnessSession reference is missing",
        ));
    };
    let Some(agent) = AgentRepo::get_by_id(db, expected_agent_id).await? else {
        return Err(ServiceError::not_found(
            "agent",
            expected_agent_id.to_owned(),
        ));
    };
    let execution_harness_kind = execution
        .executor_config_snapshot_json
        .as_deref()
        .and_then(|snapshot| serde_json::from_str::<Value>(snapshot).ok())
        .and_then(|snapshot| {
            snapshot
                .get("executor_type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        });
    if session.agent_id != expected_agent_id
        || execution.agent_id.as_deref() != Some(expected_agent_id)
        || !matches!(
            execution.actor_ref(),
            Some(db::ActorRef::Agent(ref actor_agent_id)) if actor_agent_id == expected_agent_id
        )
        || session.profile_id.as_deref() != Some(agent.profile_id.as_str())
        || execution_harness_kind
            .as_deref()
            .is_some_and(|harness_kind| harness_kind != session.harness_kind)
        || (session.workspace_id.is_some() && session.workspace_id.as_deref() != workspace_id)
        || !harness_session_identity_matches_snapshot(
            &agent.executor_type,
            &agent.config_json,
            agent.credential_ref.as_deref(),
            &session.harness_kind,
            &session.profile_snapshot_json,
        )
        || !harness_identity_matches_snapshot(
            &agent.executor_type,
            &agent.config_json,
            agent.credential_ref.as_deref(),
            execution.executor_config_snapshot_json.as_deref(),
        )
    {
        return Err(ServiceError::invalid_operation(
            "executor availability continuation HarnessSession does not match the exact Agent, profile, harness, and workspace",
        ));
    }
    let external_session_id = session
        .external_session_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match &session.status {
        HarnessSessionStatus::Pending if external_session_id.is_none() => {
            Ok(ExecutorUnavailableSessionContinuation::Fresh)
        }
        HarnessSessionStatus::Active if external_session_id.is_some() => reusable_harness_session_for_agent(
            db,
            execution,
            expected_agent_id,
            workspace_id,
        )
        .await?
        .map(|session| ExecutorUnavailableSessionContinuation::Resume(Box::new(session)))
        .ok_or_else(|| {
            ServiceError::invalid_operation(
                "executor availability continuation HarnessSession is not resumable",
            )
        }),
        HarnessSessionStatus::Pending => Err(ServiceError::invalid_operation(
            "executor availability continuation has a pending HarnessSession with a native identity; refusing to guess",
        )),
        HarnessSessionStatus::Ended | HarnessSessionStatus::Failed => {
            Err(ServiceError::invalid_operation(
                "executor availability continuation HarnessSession is no longer reusable",
            ))
        }
        HarnessSessionStatus::Active => Err(ServiceError::invalid_operation(
            "executor availability continuation active HarnessSession has no native identity",
        )),
    }
}

pub(crate) async fn validate_executor_unavailable_source(
    db: &SqliteDb,
    origin: &Execution,
    work_unit: &db::WorkUnit,
    agent: &Agent,
) -> Result<()> {
    if origin.status != ExecutionStatus::Failed
        || origin.task_id != work_unit.task_id
        || origin.work_unit_id.as_deref() != Some(work_unit.id.as_str())
        || origin.work_unit_version != Some(work_unit.version)
        || origin.role != work_unit.role
        || work_unit.status != db::WorkUnitStatus::Open
    {
        return Err(ServiceError::invalid_operation(
            "executor availability continuation requires the current open WorkUnit revision and typed failed source",
        ));
    }
    if work_unit.assigned_actor.as_ref() != Some(&db::ActorRef::Agent(agent.id.clone()))
        || origin.agent_id.as_deref() != Some(agent.id.as_str())
        || origin.actor_ref() != Some(db::ActorRef::Agent(agent.id.clone()))
    {
        return Err(ServiceError::AuthorizationDenied {
            message: "executor availability continuation requires the exact current WorkUnit Agent"
                .to_owned(),
        });
    }
    if crate::executor_availability::executor_availability_hint(origin)
        == crate::executor_availability::ExecutorAvailabilityHint::NotApplicable
    {
        return Err(ServiceError::invalid_operation(
            "executor availability continuation requires a typed executor_unavailable source",
        ));
    }
    if !crate::executor_availability::execution_is_latest_for_work_unit(
        db,
        &origin.id,
        &work_unit.id,
    )
    .await?
    {
        return Err(ServiceError::invalid_operation(
            "executor availability continuation source is not the latest WorkUnit attempt",
        ));
    }
    if crate::executor_availability::execution_has_uncertain_provider_start(db, &origin.id).await? {
        return Err(ServiceError::invalid_operation(
            "executor availability continuation source has an uncertain provider Start",
        ));
    }
    if !executor_snapshot_matches_current_agent(origin, agent) {
        return Err(ServiceError::invalid_operation(
            "executor availability continuation source does not match the current Agent profile and harness identity",
        ));
    }
    Ok(())
}

fn executor_snapshot_matches_current_agent(execution: &Execution, agent: &Agent) -> bool {
    let Some(snapshot) = execution
        .executor_config_snapshot_json
        .as_deref()
        .and_then(|snapshot| serde_json::from_str::<Value>(snapshot).ok())
    else {
        return false;
    };
    if snapshot.get("agent_id").and_then(Value::as_str) != Some(agent.id.as_str())
        || snapshot.get("profile_id").and_then(Value::as_str) != Some(agent.profile_id.as_str())
    {
        return false;
    }
    if snapshot
        .get("executor_type")
        .and_then(Value::as_str)
        .is_none()
        || snapshot.get("config").is_none()
    {
        return false;
    }
    harness_identity_matches_value(
        &agent.executor_type,
        &agent.config_json,
        agent.credential_ref.as_deref(),
        &snapshot,
    )
}

fn harness_session_identity_matches_snapshot(
    agent_harness_kind: &str,
    agent_config_json: &str,
    agent_credential_ref: Option<&str>,
    session_harness_kind: &str,
    profile_snapshot_json: &str,
) -> bool {
    let (Ok(agent_kind), Ok(session_kind), Ok(snapshot)) = (
        agent_harness_kind.parse::<executors::ExecutorKind>(),
        session_harness_kind.parse::<executors::ExecutorKind>(),
        serde_json::from_str::<Value>(profile_snapshot_json),
    ) else {
        return false;
    };
    let Some(snapshot_kind) = snapshot
        .get("executor_type")
        .and_then(Value::as_str)
        .and_then(|kind| kind.parse::<executors::ExecutorKind>().ok())
    else {
        return false;
    };
    if agent_kind != session_kind || snapshot_kind != session_kind {
        return false;
    }
    harness_identity_matches_value(
        agent_harness_kind,
        agent_config_json,
        agent_credential_ref,
        &snapshot,
    )
}

fn harness_identity_matches_snapshot(
    agent_harness_kind: &str,
    agent_config_json: &str,
    agent_credential_ref: Option<&str>,
    snapshot_json: Option<&str>,
) -> bool {
    let Some(snapshot) =
        snapshot_json.and_then(|snapshot| serde_json::from_str::<Value>(snapshot).ok())
    else {
        return false;
    };
    harness_identity_matches_value(
        agent_harness_kind,
        agent_config_json,
        agent_credential_ref,
        &snapshot,
    )
}

pub(crate) fn harness_identity_matches_value(
    agent_harness_kind: &str,
    agent_config_json: &str,
    agent_credential_ref: Option<&str>,
    snapshot: &Value,
) -> bool {
    let (Ok(agent_kind), Ok(agent_config)) = (
        agent_harness_kind.parse::<executors::ExecutorKind>(),
        serde_json::from_str::<Value>(agent_config_json),
    ) else {
        return false;
    };
    let Some(snapshot_kind) = snapshot
        .get("executor_type")
        .and_then(Value::as_str)
        .and_then(|kind| kind.parse::<executors::ExecutorKind>().ok())
    else {
        return false;
    };
    let Some(snapshot_config) = snapshot.get("config") else {
        return false;
    };
    if agent_kind != snapshot_kind {
        return false;
    }
    let current_credential_ref = agent_credential_ref
        .map(str::trim)
        .filter(|reference| !reference.is_empty());
    let historical_credential_ref = snapshot
        .get("credential_ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reference| !reference.is_empty());
    current_credential_ref == historical_credential_ref
        && executors::validate_same_agent_candidate(
            &agent_kind,
            &agent_config,
            &snapshot_kind,
            snapshot_config,
        )
        .is_ok()
}

/// Build the runtime-only invocation from the durable HarnessSession link.
/// Absence means Start. A present but unusable link is an explicit failure and
/// can never be rewritten into a fresh run.
pub async fn harness_invocation_for_execution(
    db: &SqliteDb,
    execution: &Execution,
    workspace_id: Option<&str>,
) -> Result<api_types::HarnessInvocation> {
    let Some(harness_session_id) = execution.harness_session_id.as_deref() else {
        return Ok(api_types::HarnessInvocation::Start);
    };
    let Some(session) = db::HarnessSessionRepo::get_by_id(db, harness_session_id).await? else {
        return Err(ServiceError::invalid_operation(
            "Execution HarnessSession reference is missing",
        ));
    };
    if session.status == db::HarnessSessionStatus::Pending && session.external_session_id.is_none()
    {
        // New Agent Executions receive a pending session row before dispatch.
        // That row is the destination for the session created by Start, not a
        // request to Resume an external session that does not exist yet.
        return Ok(api_types::HarnessInvocation::Start);
    }
    let external_session_id =
        resumable_external_session(db, execution, execution.agent_id.as_deref(), workspace_id)
            .await?
            .ok_or_else(|| {
                ServiceError::invalid_operation(
            "explicit HarnessSession is not resumable under its historical capability evidence",
        )
            })?;
    Ok(api_types::HarnessInvocation::Resume {
        external_session_id,
    })
}

/// Validate a parent-provided HarnessSession for child attachment. Actor
/// selection happens before this function; role/task/model similarity is not a
/// continuity condition.
pub(crate) async fn reusable_harness_session_for_agent(
    db: &SqliteDb,
    execution: &Execution,
    agent_id: &str,
    workspace_id: Option<&str>,
) -> Result<Option<HarnessSession>> {
    let Some(harness_session_id) = execution.harness_session_id.as_deref() else {
        return Ok(None);
    };
    let Some(session) = HarnessSessionRepo::get_by_id(db, harness_session_id).await? else {
        return Ok(None);
    };
    let Some(agent) = AgentRepo::get_by_id(db, agent_id).await? else {
        return Ok(None);
    };
    let execution_harness_kind = execution
        .executor_config_snapshot_json
        .as_deref()
        .and_then(|snapshot| serde_json::from_str::<Value>(snapshot).ok())
        .and_then(|snapshot| {
            snapshot
                .get("executor_type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        });
    if session.agent_id != agent_id
        || !matches!(
            execution.actor_ref(),
            Some(db::ActorRef::Agent(ref actor_agent_id)) if actor_agent_id == agent_id
        )
        || !matches!(&session.status, HarnessSessionStatus::Active)
        || !session
            .external_session_id
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        || execution_harness_kind
            .as_deref()
            .is_some_and(|harness_kind| harness_kind != session.harness_kind)
        || !harness_session_identity_matches_snapshot(
            &agent.executor_type,
            &agent.config_json,
            agent.credential_ref.as_deref(),
            &session.harness_kind,
            &session.profile_snapshot_json,
        )
        || !harness_identity_matches_snapshot(
            &agent.executor_type,
            &agent.config_json,
            agent.credential_ref.as_deref(),
            execution.executor_config_snapshot_json.as_deref(),
        )
        || (session.workspace_id.is_some() && session.workspace_id.as_deref() != workspace_id)
    {
        return Ok(None);
    }
    if !harness_session_resume_is_available(&session) {
        return Ok(None);
    }
    Ok(Some(session))
}

/// PR2 wrote Agent tag JSON into this column. New snapshots use the typed
/// HarnessCapabilities shape; that evidence wins. For untyped PR2 history,
/// only adapter kinds whose concrete PR2 integration explicitly implemented
/// resume receive this bounded compatibility allowance. PR13 removes it.
fn harness_session_resume_is_available(session: &HarnessSession) -> bool {
    let Ok(snapshot) = serde_json::from_str::<Value>(&session.capabilities_snapshot_json) else {
        return false;
    };
    match api_types::HarnessCapabilitiesSnapshot::from_value(&snapshot) {
        api_types::HarnessCapabilitiesSnapshotRead::VersionedV1(capabilities) => {
            return capabilities.resume.is_available();
        }
        api_types::HarnessCapabilitiesSnapshotRead::UnsupportedVersion(_)
        | api_types::HarnessCapabilitiesSnapshotRead::Malformed => return false,
        api_types::HarnessCapabilitiesSnapshotRead::Unversioned => {}
    }
    // Bounded PR2 compatibility: only its exact tag-array/empty-object shapes
    // and integrations with an implemented exact resume protocol are trusted.
    // Partial capability-looking objects and malformed/future versioned data
    // never enter this path. PR13 removes this allowlist.
    let legacy_shape = snapshot
        .as_array()
        .is_some_and(|tags| tags.iter().all(Value::is_string))
        || snapshot.as_object().is_some_and(serde_json::Map::is_empty);
    if !legacy_shape {
        return false;
    }
    is_known_pr2_resume_harness(&session.harness_kind)
}

fn is_known_pr2_resume_harness(harness_kind: &str) -> bool {
    matches!(
        harness_kind,
        "codex" | "claude_code" | "cursor" | "opencode" | "smith"
    )
}

#[cfg(test)]
mod harness_identity_tests {
    use super::*;

    #[test]
    fn historical_session_identity_allows_run_config_but_rejects_harness_account_and_credential_changes(
    ) {
        let current_config = r#"{"model":"gpt-5","env":{"CODEX_HOME":"/accounts/one"}}"#;
        let same_identity_new_model = r#"{"executor_type":"codex","credential_ref":"cred-one","config":{"model":"gpt-5.1","model_reasoning_effort":"high","env":{"CODEX_HOME":"/accounts/one"}}}"#;
        assert!(harness_session_identity_matches_snapshot(
            "codex",
            current_config,
            Some("cred-one"),
            "codex",
            same_identity_new_model,
        ));

        let other_harness = r#"{"executor_type":"cursor","credential_ref":"cred-one","config":{"model":"gpt-5.1"}}"#;
        assert!(!harness_session_identity_matches_snapshot(
            "codex",
            current_config,
            Some("cred-one"),
            "cursor",
            other_harness,
        ));

        let other_account = r#"{"executor_type":"codex","credential_ref":"cred-one","config":{"model":"gpt-5","env":{"CODEX_HOME":"/accounts/two"}}}"#;
        assert!(!harness_session_identity_matches_snapshot(
            "codex",
            current_config,
            Some("cred-one"),
            "codex",
            other_account,
        ));

        assert!(!harness_session_identity_matches_snapshot(
            "codex",
            current_config,
            Some("cred-two"),
            "codex",
            same_identity_new_model,
        ));
        assert!(!harness_session_identity_matches_snapshot(
            "codex",
            current_config,
            Some("cred-one"),
            "codex",
            r#"{"executor_type":"codex","config":{"model":"gpt-5"}}"#,
        ));
        assert!(!harness_session_identity_matches_snapshot(
            "codex",
            current_config,
            Some("cred-one"),
            "codex",
            "{malformed",
        ));
    }
}

pub(super) fn publish_terminal_execution_event(service: &TaskService, execution: &Execution) {
    match execution.status {
        ExecutionStatus::Completed => service.publish(ForgeEvent {
            event_type: "execution.completed".to_owned(),
            entity_id: execution.id.clone(),
            timestamp: event_timestamp(),
            context: EventContext::ExecutionCompleted {
                task_id: execution.task_id.clone(),
            },
        }),
        ExecutionStatus::Failed => service.publish(ForgeEvent {
            event_type: "execution.failed".to_owned(),
            entity_id: execution.id.clone(),
            timestamp: event_timestamp(),
            context: EventContext::ExecutionFailed {
                task_id: execution.task_id.clone(),
                error: execution
                    .error
                    .clone()
                    .unwrap_or_else(|| "execution failed".to_owned()),
            },
        }),
        ExecutionStatus::Cancelled => service.publish(ForgeEvent {
            event_type: "execution.cancelled".to_owned(),
            entity_id: execution.id.clone(),
            timestamp: event_timestamp(),
            context: EventContext::ExecutionCancelled {
                task_id: execution.task_id.clone(),
                reason: execution
                    .error
                    .clone()
                    .unwrap_or_else(|| "execution cancelled".to_owned()),
            },
        }),
        ExecutionStatus::Running => {}
    };
}

pub(super) async fn clear_execution_retry_metadata(db: &SqliteDb, task: &Task) -> Result<()> {
    let mut metadata = TaskMetadata::parse(task.metadata_json.as_deref()).map_err(|error| {
        ServiceError::invalid_operation(format!("invalid task metadata for {}: {error}", task.id))
    })?;
    let mut changed = false;
    for key in ["execution_retry_count", "last_execution_failure_at"] {
        changed |= metadata.extra.remove(key).is_some();
    }
    if changed {
        TaskRepo::set_metadata_json(db, &task.id, metadata.to_json(), &now_rfc3339()).await?;
    }
    Ok(())
}

pub(super) fn usage_provider_from_agent_config(agent_config: &Value) -> String {
    usage_provider_for_executor_type(agent_config.get("executor_type").and_then(Value::as_str))
}

pub(super) fn usage_provider_from_snapshot(snapshot_json: Option<&str>) -> String {
    let executor_type = snapshot_json
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| {
            value
                .get("executor_type")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    usage_provider_for_executor_type(executor_type.as_deref())
}

fn usage_provider_for_executor_type(executor_type: Option<&str>) -> String {
    match executor_type.unwrap_or_default() {
        "codex" => "openai",
        "claude_code" => "anthropic",
        "cursor" => "cursor",
        "opencode" => "opencode",
        other if !other.is_empty() => other,
        _ => "unknown",
    }
    .to_owned()
}

pub(super) fn normalize_account_usage(executor_type: &str, account_usage: &Value) -> Value {
    if executor_type != "codex" {
        return account_usage.clone();
    }
    if account_usage.get("rateLimits").is_some() {
        return account_usage.clone();
    }
    if account_usage.get("primary").is_some() || account_usage.get("planType").is_some() {
        return json!({ "rateLimits": account_usage });
    }
    account_usage.clone()
}

pub(crate) fn account_usage_from_log_entry(entry: &executors::LogEntry) -> Option<Value> {
    account_usage_from_payload(&entry.payload)
}

pub(crate) fn account_usage_from_payload(payload: &Value) -> Option<Value> {
    matches!(
        payload.get("method").and_then(Value::as_str),
        Some("account/rateLimits/updated" | "forge/cursor/usage")
    )
    .then(|| payload.get("params").cloned())
    .flatten()
}

pub(crate) fn account_usage_source_from_payload(payload: &Value) -> Option<&'static str> {
    match payload.get("method").and_then(Value::as_str) {
        Some("account/rateLimits/updated") => Some("provider_event"),
        Some("forge/cursor/usage") => Some("cursor_poll"),
        _ => None,
    }
}

fn snapshot_usage_account_key(value: &Value) -> Option<(String, Option<String>)> {
    snapshot_usage_account_key_for_host(value, None)
}

fn snapshot_usage_account_key_for_host(
    value: &Value,
    host_identity_override: Option<&str>,
) -> Option<(String, Option<String>)> {
    let executor_type = value.get("executor_type").and_then(Value::as_str)?;
    let kind = executor_type.parse::<ExecutorKind>().ok()?;
    let config = value.get("config").unwrap_or(&Value::Null);
    let daemon_id = host_identity_override
        .filter(|id| !id.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            value
                .get("resolved_daemon_id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(ToOwned::to_owned)
        });
    let host_identity = daemon_id.as_deref().unwrap_or("server-local");
    let credential_ref = value
        .get("credential_ref")
        .and_then(Value::as_str)
        .filter(|reference| !reference.trim().is_empty());
    let account_key =
        executors::account_key_for_context(&kind, config, host_identity, credential_ref);
    Some((account_key, daemon_id))
}

fn account_usage_source(value: &Value) -> &'static str {
    if value.get("executor_type").and_then(Value::as_str) == Some("cursor") {
        "cursor_poll"
    } else {
        "provider_event"
    }
}

pub(crate) async fn persist_account_usage_snapshot(
    db: &SqliteDb,
    snapshot: Option<&str>,
    execution_id: &str,
    account_usage: &Value,
) -> Result<()> {
    persist_account_usage_snapshot_with_host(db, snapshot, execution_id, account_usage, None).await
}

pub(crate) async fn persist_account_usage_snapshot_with_host(
    db: &SqliteDb,
    snapshot: Option<&str>,
    execution_id: &str,
    account_usage: &Value,
    host_identity: Option<&str>,
) -> Result<()> {
    let source = snapshot
        .and_then(|snapshot| serde_json::from_str::<Value>(snapshot).ok())
        .map(|value| account_usage_source(&value))
        .unwrap_or("provider_event");
    persist_account_usage_snapshot_with_source_and_host(
        db,
        snapshot,
        execution_id,
        account_usage,
        source,
        host_identity,
    )
    .await
}

pub(crate) async fn persist_account_usage_snapshot_with_source_and_host(
    db: &SqliteDb,
    snapshot: Option<&str>,
    execution_id: &str,
    account_usage: &Value,
    source: &str,
    host_identity: Option<&str>,
) -> Result<()> {
    let Some(snapshot) = snapshot else {
        return Ok(());
    };
    let value: Value = serde_json::from_str(snapshot).map_err(|error| {
        ServiceError::invalid_operation(format!(
            "invalid executor snapshot for account usage: {error}"
        ))
    })?;
    let Some(executor_type) = value.get("executor_type").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some((account_key, daemon_id)) = (match host_identity {
        Some(host_identity) => snapshot_usage_account_key_for_host(&value, Some(host_identity)),
        None => snapshot_usage_account_key(&value),
    }) else {
        return Ok(());
    };
    let usage_json = normalize_account_usage(executor_type, account_usage);
    let captured_at = now_rfc3339();
    let stale_after = (chrono::Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
    sqlx::query(
        "INSERT INTO account_usage_snapshot
         (id, account_key, executor_type, daemon_id, source, usage_json, captured_at, stale_after, execution_id)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new_uuid_v4())
    .bind(account_key)
    .bind(executor_type)
    .bind(daemon_id.as_deref())
    .bind(source)
    .bind(usage_json.to_string())
    .bind(captured_at)
    .bind(stale_after)
    .bind(execution_id)
    .execute(db.pool())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        account_usage_from_log_entry, account_usage_source_from_payload,
        harness_session_resume_is_available, normalize_account_usage, snapshot_usage_account_key,
    };
    use db::{HarnessSession, HarnessSessionStatus};
    use executors::{LogEntry, LogKind, LogStream};
    use serde_json::json;

    fn harness_session(harness_kind: &str, capabilities: serde_json::Value) -> HarnessSession {
        HarnessSession {
            id: "session-row".to_owned(),
            agent_id: "agent-1".to_owned(),
            harness_kind: harness_kind.to_owned(),
            external_session_id: Some("external-session".to_owned()),
            profile_id: None,
            profile_snapshot_json: "{}".to_owned(),
            capabilities_snapshot_json: capabilities.to_string(),
            workspace_id: Some("workspace-1".to_owned()),
            status: HarnessSessionStatus::Active,
            predecessor_session_id: None,
            created_at: "2026-09-23T00:00:00Z".to_owned(),
            updated_at: "2026-09-23T00:00:00Z".to_owned(),
            last_activity_at: None,
        }
    }

    #[test]
    fn historical_resume_support_is_typed_or_narrow_pr2_compatibility() {
        let mut typed = api_types::HarnessCapabilities::unknown();
        typed.resume = api_types::CapabilitySupport::Native;
        assert!(harness_session_resume_is_available(&harness_session(
            "custom_harness",
            serde_json::to_value(typed.snapshot()).unwrap(),
        )));

        assert!(!harness_session_resume_is_available(&harness_session(
            "custom_harness",
            serde_json::to_value(api_types::HarnessCapabilities::unknown().snapshot()).unwrap(),
        )));
        assert!(!harness_session_resume_is_available(&harness_session(
            "codex",
            json!({"resume":"unsupported"}),
        )));
        assert!(!harness_session_resume_is_available(&harness_session(
            "codex",
            json!({"resume":"native"}),
        )));
        assert!(!harness_session_resume_is_available(&harness_session(
            "codex",
            json!(["legacy-tag", 7]),
        )));
        assert!(!harness_session_resume_is_available(&harness_session(
            "codex",
            json!({"schema_version":"one", "capabilities":{"resume":"native"}}),
        )));
        assert!(!harness_session_resume_is_available(&harness_session(
            "codex",
            json!({"schema_version":1, "capabilities":{"resume":"future_native"}}),
        )));
        assert!(!harness_session_resume_is_available(&harness_session(
            "gemini",
            json!(["legacy-agent-tag"]),
        )));
        assert!(harness_session_resume_is_available(&harness_session(
            "codex",
            json!(["legacy-agent-tag"]),
        )));
        assert!(harness_session_resume_is_available(&harness_session(
            "codex",
            json!({})
        )));
        assert!(!harness_session_resume_is_available(&harness_session(
            "codex",
            json!({"schema_version": 2, "capabilities": {"resume":"native"}}),
        )));
    }

    #[test]
    fn wraps_codex_rate_limit_params_as_rate_limits() {
        let params = json!({
            "planType": "plus",
            "primary": { "usedPercent": 19, "windowDurationMins": 300 }
        });
        assert_eq!(
            normalize_account_usage("codex", &params),
            json!({ "rateLimits": params })
        );
    }

    #[test]
    fn leaves_cursor_and_wrapped_codex_payloads_unchanged() {
        let cursor = json!({ "plan": "Pro", "categories": { "included": 11 } });
        let wrapped = json!({
            "rateLimits": { "planType": "plus", "primary": { "usedPercent": 2 } }
        });
        assert_eq!(normalize_account_usage("cursor", &cursor), cursor);
        assert_eq!(normalize_account_usage("codex", &wrapped), wrapped);
    }

    #[test]
    fn usage_account_key_uses_resolved_daemon_and_wrapper_independent_context() {
        let snapshot = json!({
            "executor_type": "codex",
            "config": { "base_command_override": "codex-work" },
            "resolved_daemon_id": "daemon-auto",
            "agent_daemon_id": null
        });
        assert_eq!(
            snapshot_usage_account_key(&snapshot),
            Some((
                "codex@daemon-auto".to_owned(),
                Some("daemon-auto".to_owned())
            ))
        );
    }

    #[test]
    fn usage_account_key_records_resolved_host_for_pinned_agent() {
        let snapshot = json!({
            "executor_type": "codex",
            "config": { "env": { "CODEX_HOME": "/tmp/codex-plus2" } },
            "resolved_daemon_id": "daemon-auto",
            "agent_daemon_id": "daemon-pinned"
        });
        assert_eq!(
            snapshot_usage_account_key(&snapshot),
            Some((
                "codex@daemon-auto:home=/tmp/codex-plus2".to_owned(),
                Some("daemon-auto".to_owned())
            ))
        );
    }

    #[test]
    fn usage_account_key_uses_explicit_credential_reference_across_hosts() {
        let mut snapshot = json!({
            "executor_type": "codex",
            "config": { "env": { "CODEX_HOME": "/tmp/codex-plus2" } },
            "resolved_daemon_id": "daemon-a",
            "credential_ref": "credential-1"
        });
        let first = snapshot_usage_account_key(&snapshot);
        snapshot["resolved_daemon_id"] = json!("daemon-b");
        assert_eq!(
            first.as_ref().map(|value| &value.0),
            snapshot_usage_account_key(&snapshot)
                .as_ref()
                .map(|value| &value.0)
        );
        assert_eq!(
            first,
            Some((
                "codex:credential=credential-1".to_owned(),
                Some("daemon-a".to_owned())
            ))
        );
    }

    #[test]
    fn extracts_native_codex_rate_limit_events_from_logs() {
        let entry = LogEntry {
            schema_version: 1,
            sequence: 3,
            timestamp: "2026-09-07T00:00:00Z".to_owned(),
            execution_id: "exec".to_owned(),
            kind: LogKind::SessionInfo,
            stream: LogStream::Main,
            payload: json!({
                "method": "account/rateLimits/updated",
                "params": { "planType": "plus", "primary": { "usedPercent": 21 } }
            }),
            truncated: false,
        };
        assert_eq!(
            account_usage_from_log_entry(&entry),
            Some(json!({ "planType": "plus", "primary": { "usedPercent": 21 } }))
        );
        assert_eq!(
            account_usage_from_log_entry(&LogEntry {
                payload: json!({ "method": "turn/completed" }),
                ..entry
            }),
            None
        );
    }

    #[test]
    fn classifies_remote_cursor_usage_as_explicit_polling() {
        let payload = json!({
            "method": "forge/cursor/usage",
            "params": { "plan": "Pro" },
            "source": "cursor_poll"
        });
        assert_eq!(
            account_usage_source_from_payload(&payload),
            Some("cursor_poll")
        );
        assert_eq!(
            super::account_usage_from_payload(&payload),
            Some(json!({ "plan": "Pro" }))
        );
    }
}
