//! Per-WorkUnit executor availability derived only from durable routing provenance.
//!
//! A typed `executor_unavailable` failure belongs to the exact Execution that
//! produced it. Aggregate Task state, assistant text, and generic error strings
//! never decide whether the current WorkUnit revision may be admitted again.
//! The newest Execution for the WorkUnit is authoritative: an older failure
//! cannot block a newer running/completed attempt, a different Actor, a newer
//! WorkUnit version, or a reconfigured Agent profile.

use chrono::{DateTime, Utc};
use db::{
    ActorRef, Agent, AgentRepo, Execution, ExecutionRepo, ExecutionStatus, SqliteDb, WorkUnit,
};
use serde_json::Value;

/// Typed availability evidence read from one persisted Execution snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecutorAvailabilityHint {
    NotApplicable,
    MissingRetryAt,
    InvalidRetryAt,
    RetryAt(DateTime<Utc>),
}

/// Whether the exact current WorkUnit/Actor/profile is still waiting on the
/// deadline persisted by its newest failed Execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkUnitExecutorAvailability {
    Available,
    WaitingUntil {
        retry_at: DateTime<Utc>,
        origin_execution_id: String,
    },
    RetryDue {
        origin_execution_id: String,
    },
    MissingRetryAt {
        origin_execution_id: String,
    },
    InvalidRetryAt {
        origin_execution_id: String,
    },
}

impl WorkUnitExecutorAvailability {
    /// A future or unusable deadline withholds readiness and workspace
    /// preparation. A due deadline remains progressable through the single
    /// idempotent same-Actor follow-up path.
    pub(crate) fn blocks_readiness(&self) -> bool {
        matches!(
            self,
            Self::WaitingUntil { .. } | Self::MissingRetryAt { .. } | Self::InvalidRetryAt { .. }
        )
    }

    /// Fresh WorkUnit admission is never allowed while a typed failure owns the
    /// current exact scope. A due deadline is renewed as a child of its exact
    /// origin Execution instead of starting a new root attempt.
    pub(crate) fn fresh_admission_allowed(&self) -> bool {
        matches!(self, Self::Available)
    }

    pub(crate) fn same_agent_retry_due(&self) -> bool {
        matches!(self, Self::RetryDue { .. })
    }

    pub(crate) fn origin_execution_id(&self) -> Option<&str> {
        match self {
            Self::Available => None,
            Self::WaitingUntil {
                origin_execution_id,
                ..
            }
            | Self::RetryDue {
                origin_execution_id,
            }
            | Self::MissingRetryAt {
                origin_execution_id,
            }
            | Self::InvalidRetryAt {
                origin_execution_id,
            } => Some(origin_execution_id),
        }
    }

    /// Human-readable preflight reason. It names only the typed deadline, not
    /// provider prose or credentials.
    pub(crate) fn reason(&self) -> Option<String> {
        match self {
            Self::Available => None,
            Self::WaitingUntil { retry_at, .. } => Some(format!(
                "assigned Agent executor is unavailable until {}",
                retry_at.to_rfc3339()
            )),
            Self::RetryDue { .. } => None,
            Self::MissingRetryAt { .. } => Some(
                "assigned Agent executor reported typed unavailability without a retry deadline; fresh admission is withheld"
                    .to_owned(),
            ),
            Self::InvalidRetryAt { .. } => Some(
                "assigned Agent executor reported typed unavailability with an invalid retry deadline; fresh admission is withheld"
                    .to_owned(),
            ),
        }
    }
}

/// Reads only the authoritative persisted routing snapshot. Assistant text,
/// Execution.error, and event payload strings never classify availability.
pub(crate) fn executor_availability_hint(execution: &Execution) -> ExecutorAvailabilityHint {
    executor_availability_hint_from_snapshot(
        &execution.status,
        execution.executor_config_snapshot_json.as_deref(),
    )
}

pub(crate) fn executor_availability_hint_from_snapshot(
    status: &ExecutionStatus,
    snapshot: Option<&str>,
) -> ExecutorAvailabilityHint {
    if status != &ExecutionStatus::Failed {
        return ExecutorAvailabilityHint::NotApplicable;
    }
    let Some(snapshot) = snapshot.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) else {
        return ExecutorAvailabilityHint::NotApplicable;
    };
    let Some(routing) = snapshot.get(executors::ROUTING_SNAPSHOT_KEY) else {
        return ExecutorAvailabilityHint::NotApplicable;
    };
    if routing
        .pointer("/disposition/failure_class")
        .and_then(Value::as_str)
        != Some("executor_unavailable")
    {
        return ExecutorAvailabilityHint::NotApplicable;
    }
    match routing.pointer("/disposition/retry_at") {
        None | Some(Value::Null) => ExecutorAvailabilityHint::MissingRetryAt,
        Some(Value::String(retry_at)) => match DateTime::parse_from_rfc3339(retry_at) {
            Ok(retry_at) => ExecutorAvailabilityHint::RetryAt(retry_at.with_timezone(&Utc)),
            Err(_) => ExecutorAvailabilityHint::InvalidRetryAt,
        },
        Some(_) => ExecutorAvailabilityHint::InvalidRetryAt,
    }
}

/// Whether this exact Execution is the newest attempt recorded for its
/// WorkUnit. Older failure evidence never controls a newer running/completed
/// attempt or a reconfiguration that happened after it.
pub(crate) async fn execution_is_latest_for_work_unit(
    db: &SqliteDb,
    execution_id: &str,
    work_unit_id: &str,
) -> crate::Result<bool> {
    let latest_execution_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM execution
         WHERE work_unit_id = ?
         ORDER BY created_at DESC, rowid DESC
         LIMIT 1",
    )
    .bind(work_unit_id)
    .fetch_optional(db.pool())
    .await?;
    Ok(latest_execution_id.as_deref() == Some(execution_id))
}

/// Whether an exact Execution crossed an ambiguous provider Start boundary.
/// Such an attempt is never blindly renewed.
pub(crate) async fn execution_has_uncertain_provider_start(
    db: &SqliteDb,
    execution_id: &str,
) -> crate::Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM domain_event
            WHERE entity_type = 'execution' AND entity_id = ?
              AND event_type = 'execution.provider_start_uncertain'
        )",
    )
    .bind(execution_id)
    .fetch_one(db.pool())
    .await?)
}

/// Resolve the exact current assignment and compare the newest Execution for
/// that WorkUnit against it.
pub(crate) async fn work_unit_executor_availability(
    db: &SqliteDb,
    work_unit: &WorkUnit,
) -> crate::Result<WorkUnitExecutorAvailability> {
    let Some(ActorRef::Agent(agent_id)) = work_unit.assigned_actor.as_ref() else {
        return Ok(WorkUnitExecutorAvailability::Available);
    };
    let Some(agent) = AgentRepo::get_by_id(db, agent_id).await? else {
        return Ok(WorkUnitExecutorAvailability::Available);
    };
    work_unit_executor_availability_for_agent(db, work_unit, &agent, Utc::now()).await
}

pub(crate) async fn work_unit_executor_availability_for_agent(
    db: &SqliteDb,
    work_unit: &WorkUnit,
    agent: &Agent,
    now: DateTime<Utc>,
) -> crate::Result<WorkUnitExecutorAvailability> {
    let Some(latest_execution_id) = sqlx::query_scalar::<_, String>(
        "SELECT id FROM execution
         WHERE work_unit_id = ?
         ORDER BY created_at DESC, rowid DESC
         LIMIT 1",
    )
    .bind(&work_unit.id)
    .fetch_optional(db.pool())
    .await?
    else {
        return Ok(WorkUnitExecutorAvailability::Available);
    };
    let Some(execution) = ExecutionRepo::get_by_id(db, &latest_execution_id).await? else {
        return Ok(WorkUnitExecutorAvailability::Available);
    };
    if !execution_belongs_to_current_assignment(&execution, work_unit, agent) {
        return Ok(WorkUnitExecutorAvailability::Available);
    }
    let Some(snapshot) = execution
        .executor_config_snapshot_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
    else {
        return Ok(WorkUnitExecutorAvailability::Available);
    };
    // A profile change invalidates the historical deadline evidence for the
    // reconfigured Actor, even when the WorkUnit version did not change.
    if !snapshot_matches_current_agent(&snapshot, agent) {
        return Ok(WorkUnitExecutorAvailability::Available);
    }
    match executor_availability_hint(&execution) {
        ExecutorAvailabilityHint::NotApplicable => Ok(WorkUnitExecutorAvailability::Available),
        ExecutorAvailabilityHint::MissingRetryAt => {
            Ok(WorkUnitExecutorAvailability::MissingRetryAt {
                origin_execution_id: execution.id,
            })
        }
        ExecutorAvailabilityHint::InvalidRetryAt => {
            Ok(WorkUnitExecutorAvailability::InvalidRetryAt {
                origin_execution_id: execution.id,
            })
        }
        ExecutorAvailabilityHint::RetryAt(retry_at) if retry_at > now => {
            Ok(WorkUnitExecutorAvailability::WaitingUntil {
                retry_at,
                origin_execution_id: execution.id,
            })
        }
        ExecutorAvailabilityHint::RetryAt(_) => Ok(WorkUnitExecutorAvailability::RetryDue {
            origin_execution_id: execution.id,
        }),
    }
}

fn execution_belongs_to_current_assignment(
    execution: &Execution,
    work_unit: &WorkUnit,
    agent: &Agent,
) -> bool {
    execution.status == ExecutionStatus::Failed
        && execution.task_id == work_unit.task_id
        && execution.work_unit_id.as_deref() == Some(work_unit.id.as_str())
        && execution.work_unit_version == Some(work_unit.version)
        && execution.role == work_unit.role
        && execution.agent_id.as_deref() == Some(agent.id.as_str())
        && execution.actor_ref() == Some(ActorRef::Agent(agent.id.clone()))
        && work_unit.assigned_actor.as_ref() == Some(&ActorRef::Agent(agent.id.clone()))
}

fn snapshot_matches_current_agent(snapshot: &Value, agent: &Agent) -> bool {
    if snapshot
        .get("agent_id")
        .and_then(Value::as_str)
        .is_some_and(|snapshot_agent_id| snapshot_agent_id != agent.id)
    {
        return false;
    }
    if snapshot
        .get("profile_id")
        .and_then(Value::as_str)
        .is_some_and(|profile_id| profile_id != agent.profile_id)
    {
        return false;
    }
    // Identity claims are enforced whenever the historical snapshot carries
    // them. Model/config differences inside one Agent profile can be valid
    // route candidates, so same-Agent identity is validated by the existing
    // harness/account check rather than by the winning candidate's model.
    if snapshot.get("executor_type").is_some() && snapshot.get("config").is_some() {
        return crate::task_service::execution::harness_identity_matches_value(
            &agent.executor_type,
            &agent.config_json,
            agent.credential_ref.as_deref(),
            snapshot,
        );
    }
    true
}

/// The single canonical continuation prompt and key for a due typed deadline.
/// Fallback resolution and normal worker dispatch must use the same values so
/// a dispatcher race or restart replays the exact same child.
pub(crate) fn same_agent_retry_prompt(work_unit: &WorkUnit) -> String {
    work_unit
        .execution_instructions
        .clone()
        .filter(|instructions| !instructions.trim().is_empty())
        .unwrap_or_else(|| {
            "Retry the same WorkUnit using its currently assigned Agent profile after the provider retry deadline. Keep the existing TaskRole and WorkUnit scope. Do not switch to a different Agent."
                .to_owned()
        })
}

pub(crate) fn same_agent_retry_idempotency_key(origin_execution_id: &str) -> String {
    format!("executor-unavailable-same-agent:{origin_execution_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::{
        create_sqlite_pool, new_uuid_v4, now_rfc3339, run_migrations, AgentRepo, CreateAgent,
        CreateProject, CreateTask, CreateWorkUnit, ProjectRepo, TaskLifecycleState, TaskRepo, User,
        UserRepo, WorkUnitRepo, WorkUnitStatus,
    };
    use serde_json::json;
    use std::sync::Arc;

    struct Fixture {
        db: Arc<SqliteDb>,
        work_unit_id: String,
        agent_id: String,
        agent: Agent,
    }

    async fn make_fixture() -> Fixture {
        let pool = create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        run_migrations(&pool).await.expect("migrations apply");
        let db = Arc::new(SqliteDb::new(pool));
        let now = now_rfc3339();
        let owner_id = new_uuid_v4();
        UserRepo::create_user(
            &*db,
            &User {
                id: owner_id.clone(),
                email: format!("owner-{owner_id}@example.invalid"),
                password_hash: "test-hash".to_owned(),
                display_name: None,
                is_admin: false,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("owner creates");
        let project_id = new_uuid_v4();
        ProjectRepo::create(
            &*db,
            CreateProject {
                id: project_id.clone(),
                name: "Executor availability fixture".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: Some(owner_id.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Project creates");
        let task_id = new_uuid_v4();
        TaskRepo::create(
            &*db,
            CreateTask {
                id: task_id.clone(),
                project_id,
                repo_id: None,
                repositories: Vec::new(),
                parent_task_id: None,
                title: "Availability task".to_owned(),
                description: None,
                lifecycle_state: TaskLifecycleState::Active,
                is_automation: false,
                priority: 0,
                subtask_order: None,
                merge_config: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Task creates");
        let agent = AgentRepo::create(
            &*db,
            CreateAgent {
                id: new_uuid_v4(),
                name: "Availability worker".to_owned(),
                description: None,
                executor_type: "shell".to_owned(),
                model: None,
                reasoning_effort: None,
                permission_policy: None,
                prompt_template: None,
                capabilities_json: "[]".to_owned(),
                config_json: "{}".to_owned(),
                credential_ref: None,
                daemon_id: None,
                max_concurrent_tasks: 1,
                heartbeat_interval_seconds: 30,
                max_missed_heartbeats: 3,
                status: db::AgentStatus::Idle,
                last_heartbeat_at: None,
                is_default: false,
                paused: false,
                owner_id: Some(owner_id.clone()),
                visibility: "account".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Agent creates");
        let role_id = new_uuid_v4();
        db::TaskRoleRepo::create(
            &*db,
            db::CreateTaskRole {
                id: role_id.clone(),
                task_id: task_id.clone(),
                role: "implementer".to_owned(),
                coordination_mode: Some(db::CoordinationMode::Collaborative),
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("TaskRole creates");
        db::RoleMembershipRepo::add(
            &*db,
            db::CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id: role_id,
                actor_kind: db::ActorKind::Agent,
                actor_id: agent.id.clone(),
                status: db::RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Agent is eligible for exact WorkUnit role");
        let owner = ActorRef::Human(owner_id.clone());
        let work_unit_id = new_uuid_v4();
        WorkUnitRepo::create(
            &*db,
            CreateWorkUnit {
                id: work_unit_id.clone(),
                task_id: task_id.clone(),
                parent_work_unit_id: None,
                title: "implement".to_owned(),
                scope: "src/**".to_owned(),
                execution_instructions: None,
                role: "implementer".to_owned(),
                assigned_actor: Some(ActorRef::Agent(agent.id.clone())),
                requires_integration: false,
                provenance: None,
                artifact_input_ids: Vec::new(),
                repository_ids: Vec::new(),
                review_approval_gate_id: None,
                review_approval_line_id: None,
                created_by: owner,
                created_at: now.clone(),
            },
            db::CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "work_unit.created".to_owned(),
                entity_type: "work_unit".to_owned(),
                entity_id: work_unit_id.clone(),
                actor_type: "human".to_owned(),
                actor_id: Some(owner_id),
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: Some(format!("work-unit-created:{work_unit_id}")),
                payload_json: json!({"task_id": task_id}).to_string(),
                created_at: now.clone(),
            },
        )
        .await
        .expect("WorkUnit creates");
        let work_unit = WorkUnitRepo::get_by_id(&*db, &work_unit_id)
            .await
            .expect("WorkUnit loads")
            .expect("WorkUnit exists");
        assert_eq!(work_unit.status, WorkUnitStatus::Open);
        Fixture {
            db,
            work_unit_id,
            agent_id: agent.id.clone(),
            agent,
        }
    }

    async fn work_unit(fixture: &Fixture) -> WorkUnit {
        WorkUnitRepo::get_by_id(&*fixture.db, &fixture.work_unit_id)
            .await
            .expect("WorkUnit loads")
            .expect("WorkUnit exists")
    }

    async fn insert_failed_execution(
        fixture: &Fixture,
        retry_at: Option<&str>,
        actor_id: &str,
        work_unit_version: i64,
        profile_id: &str,
        created_at: &str,
    ) -> String {
        sqlx::query("DROP TRIGGER IF EXISTS work_unit_execution_admission_guard")
            .execute(fixture.db.pool())
            .await
            .expect("fixture bypasses only live workspace admission");
        let execution_id = new_uuid_v4();
        let snapshot = json!({
            "agent_id": &fixture.agent.id,
            "profile_id": profile_id,
            "executor_type": &fixture.agent.executor_type,
            "model": &fixture.agent.model,
            "reasoning_effort": &fixture.agent.reasoning_effort,
            "permission_policy": &fixture.agent.permission_policy,
            "credential_ref": &fixture.agent.credential_ref,
            "config": {},
            "routing": {
                "disposition": {
                    "failure_class": "executor_unavailable",
                    "retry_at": retry_at,
                },
                "attempts": [{"candidate_key": "worker", "outcome": "usage_exhausted"}],
            },
        });
        sqlx::query(
            "INSERT INTO execution (
                id, task_id, agent_id, actor_kind, actor_id, role, status,
                work_unit_id, work_unit_version, executor_config_snapshot_json,
                created_at, updated_at
             ) VALUES (?, ?, ?, 'agent', ?, 'implementer', 'failed', ?, ?, ?, ?, ?)",
        )
        .bind(&execution_id)
        .bind(
            WorkUnitRepo::get_by_id(&*fixture.db, &fixture.work_unit_id)
                .await
                .expect("WorkUnit loads")
                .expect("WorkUnit exists")
                .task_id,
        )
        .bind(&fixture.agent_id)
        .bind(actor_id)
        .bind(&fixture.work_unit_id)
        .bind(work_unit_version)
        .bind(snapshot.to_string())
        .bind(created_at)
        .bind(created_at)
        .execute(fixture.db.pool())
        .await
        .expect("exact failed Execution inserts");
        execution_id
    }

    fn after(seconds: i64) -> DateTime<Utc> {
        Utc::now() + chrono::Duration::seconds(seconds)
    }

    #[tokio::test]
    async fn future_typed_deadline_blocks_fresh_admission() {
        let fixture = make_fixture().await;
        let retry_at = after(600).to_rfc3339();
        let origin = insert_failed_execution(
            &fixture,
            Some(&retry_at),
            &fixture.agent_id,
            1,
            &fixture.agent.profile_id,
            &now_rfc3339(),
        )
        .await;
        let availability = work_unit_executor_availability(&fixture.db, &work_unit(&fixture).await)
            .await
            .expect("availability resolves");
        assert!(matches!(
            &availability,
            WorkUnitExecutorAvailability::WaitingUntil { .. }
        ));
        assert!(availability.blocks_readiness());
        assert!(!availability.fresh_admission_allowed());
        assert!(!availability.same_agent_retry_due());
        assert_eq!(availability.origin_execution_id(), Some(origin.as_str()));
    }

    #[tokio::test]
    async fn due_typed_deadline_permits_only_the_same_agent_renewal() {
        let fixture = make_fixture().await;
        let retry_at = after(-60).to_rfc3339();
        let origin = insert_failed_execution(
            &fixture,
            Some(&retry_at),
            &fixture.agent_id,
            1,
            &fixture.agent.profile_id,
            &now_rfc3339(),
        )
        .await;
        let availability = work_unit_executor_availability(&fixture.db, &work_unit(&fixture).await)
            .await
            .expect("availability resolves");
        assert_eq!(
            availability,
            WorkUnitExecutorAvailability::RetryDue {
                origin_execution_id: origin.clone()
            }
        );
        assert!(!availability.blocks_readiness());
        assert!(!availability.fresh_admission_allowed());
        assert!(availability.same_agent_retry_due());
        assert_eq!(
            same_agent_retry_idempotency_key(&origin),
            format!("executor-unavailable-same-agent:{origin}")
        );
    }

    #[tokio::test]
    async fn missing_or_malformed_deadline_fails_closed() {
        for retry_at in [None, Some("not-a-timestamp")] {
            let fixture = make_fixture().await;
            insert_failed_execution(
                &fixture,
                retry_at,
                &fixture.agent_id,
                1,
                &fixture.agent.profile_id,
                &now_rfc3339(),
            )
            .await;
            let availability =
                work_unit_executor_availability(&fixture.db, &work_unit(&fixture).await)
                    .await
                    .expect("availability resolves");
            assert!(availability.blocks_readiness());
            assert!(!availability.fresh_admission_allowed());
            assert!(!availability.same_agent_retry_due());
        }
    }

    #[tokio::test]
    async fn stale_or_other_actor_failure_never_blocks_current_work() {
        // A newer running attempt supersedes the old typed failure.
        let fixture = make_fixture().await;
        let retry_at = after(600).to_rfc3339();
        let older_id = insert_failed_execution(
            &fixture,
            Some(&retry_at),
            &fixture.agent_id,
            1,
            &fixture.agent.profile_id,
            "2026-01-01T00:00:00Z",
        )
        .await;
        let newer_id = new_uuid_v4();
        sqlx::query(
            "INSERT INTO execution (
                id, task_id, agent_id, actor_kind, actor_id, role, status,
                work_unit_id, work_unit_version, created_at, updated_at
             ) VALUES (?, ?, ?, 'agent', ?, 'implementer', 'running', ?, 1, ?, ?)",
        )
        .bind(&newer_id)
        .bind(
            WorkUnitRepo::get_by_id(&*fixture.db, &fixture.work_unit_id)
                .await
                .expect("WorkUnit loads")
                .expect("WorkUnit exists")
                .task_id,
        )
        .bind(&fixture.agent_id)
        .bind(&fixture.agent_id)
        .bind(&fixture.work_unit_id)
        .bind("2026-01-02T00:00:00Z")
        .bind("2026-01-02T00:00:00Z")
        .execute(fixture.db.pool())
        .await
        .expect("newer running Execution inserts");
        let availability = work_unit_executor_availability(&fixture.db, &work_unit(&fixture).await)
            .await
            .expect("availability resolves");
        assert_eq!(availability, WorkUnitExecutorAvailability::Available);
        assert!(
            !execution_is_latest_for_work_unit(&fixture.db, &older_id, &fixture.work_unit_id)
                .await
                .expect("older lateness resolves")
        );
        assert!(
            execution_is_latest_for_work_unit(&fixture.db, &newer_id, &fixture.work_unit_id)
                .await
                .expect("newer lateness resolves")
        );

        // Vary exactly one current pin at a time against valid historical
        // evidence, so a different Actor does not mask the version/profile cases.
        let stale = make_fixture().await;
        insert_failed_execution(
            &stale,
            Some(&after(600).to_rfc3339()),
            &stale.agent_id,
            1,
            &stale.agent.profile_id,
            &now_rfc3339(),
        )
        .await;
        let exact = work_unit(&stale).await;
        assert!(work_unit_executor_availability(&stale.db, &exact)
            .await
            .unwrap()
            .blocks_readiness());
        for changed_pin in ["actor", "version", "profile"] {
            let mut current = exact.clone();
            let mut agent = stale.agent.clone();
            match changed_pin {
                "actor" => {
                    current.assigned_actor = Some(ActorRef::Agent("different-agent".to_owned()))
                }
                "version" => current.version += 1,
                "profile" => agent.profile_id = "new-profile".to_owned(),
                _ => unreachable!(),
            }
            let availability =
                work_unit_executor_availability_for_agent(&stale.db, &current, &agent, Utc::now())
                    .await
                    .expect("availability resolves");
            assert_eq!(
                availability,
                WorkUnitExecutorAvailability::Available,
                "changed {changed_pin}"
            );
        }
    }

    #[tokio::test]
    async fn ordinary_cognitive_failure_preserves_normal_retry_behavior() {
        let fixture = make_fixture().await;
        let execution_id = new_uuid_v4();
        sqlx::query("DROP TRIGGER IF EXISTS work_unit_execution_admission_guard")
            .execute(fixture.db.pool())
            .await
            .expect("fixture bypasses only live workspace admission");
        sqlx::query(
            "INSERT INTO execution (
                id, task_id, agent_id, actor_kind, actor_id, role, status,
                work_unit_id, work_unit_version, executor_config_snapshot_json,
                created_at, updated_at
             ) VALUES (?, ?, ?, 'agent', ?, 'implementer', 'failed', ?, 1, ?, ?, ?)",
        )
        .bind(&execution_id)
        .bind(
            WorkUnitRepo::get_by_id(&*fixture.db, &fixture.work_unit_id)
                .await
                .expect("WorkUnit loads")
                .expect("WorkUnit exists")
                .task_id,
        )
        .bind(&fixture.agent_id)
        .bind(&fixture.agent_id)
        .bind(&fixture.work_unit_id)
        .bind(json!({"agent_id": &fixture.agent.id, "config": {}}).to_string())
        .bind(now_rfc3339())
        .bind(now_rfc3339())
        .execute(fixture.db.pool())
        .await
        .expect("ordinary failed Execution inserts");
        let availability = work_unit_executor_availability(&fixture.db, &work_unit(&fixture).await)
            .await
            .expect("availability resolves");
        assert_eq!(availability, WorkUnitExecutorAvailability::Available);
        assert!(availability.fresh_admission_allowed());
    }
}
