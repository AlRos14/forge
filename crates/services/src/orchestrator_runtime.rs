//! PR6 durable event classifier and wake dispatcher.
//!
//! `EventBus` is only a latency hint. Every admission is based on a claimed
//! SQLite `domain_event`, and every automatic dispatch has an exact durable
//! TaskRole, Actor, wake row, and Execution attempt.

use std::{collections::HashSet, sync::Arc, time::Duration as StdDuration};

use chrono::{DateTime, Duration, Utc};
use db::{
    new_uuid_v4, now_rfc3339, ActorKind, ActorRef, AgentRepo, ClaimDomainEvents, CollaborationRepo,
    CollaborationTarget, CompleteDomainEvent, CoordinationMode, CreateOrchestratorWake,
    DomainEvent, DomainEventRepo, ExecutionRepo, ExecutionStatus, GateRepo, OrchestratorWake,
    OrchestratorWakeExecution, OrchestratorWakeRepo, OrchestratorWakeState, PageRequest,
    ProposalTarget, ProposalTargetKind, RoleMembership, RoleMembershipRepo, RoleMembershipStatus,
    SortBy, SortOrder, TaskCoordinationRepo, TaskCoordinationRequestState, TaskLifecycleRepo,
    TaskRepo, TaskRepositorySetRepo, TaskRole, TaskRoleRepo, WorkUnit, WorkUnitRepo,
    WorkUnitStatus, WorkUnitWorkspaceRepo, WorkspaceRepo,
};
use events::{EventBus, ForgeEvent};
use serde_json::{json, Value};
use sha2::Digest;
use sqlx::Row;
use tokio::{sync::watch, task::JoinHandle, time::MissedTickBehavior};
use uuid::Uuid;

use crate::{
    agent_capacity::has_running_execution_capacity,
    agent_service::{compute_effective_status, EffectiveStatus},
    collaboration_service::{
        CollaborationActorSource, CollaborationService, CreateHandoffInput, CreateMessageInput,
        CreateProposalInput,
    },
    task_service::TaskService,
    Result, ServiceError,
};

use crate::coordinator_outputs::{self, CoordinatorOutputKind};
#[cfg(test)]
use crate::executor_availability::executor_availability_hint_from_snapshot;
use crate::executor_availability::{executor_availability_hint, ExecutorAvailabilityHint};
use db::HandoffIntent;
use serde::{Deserialize, Serialize};

const CONSUMER_NAME: &str = "task-orchestrator-wakes";
const EVENT_LEASE_SECONDS: i64 = 60;
const WAKE_LEASE_SECONDS: i64 = 60;
const FALLBACK_POLL: StdDuration = StdDuration::from_secs(5);
const REVIEW_RECOVERY_INTERVAL: StdDuration = StdDuration::from_secs(30);

// SQLite must first select the small live wake set, rather than scan historical
// Execution events on every recovery tick. CROSS JOIN fixes that join order;
// the exact attempt, Task, terminal status and event predicates remain required.
const TERMINAL_WAKE_RECOVERY_SQL: &str = "SELECT event.id FROM orchestrator_wake wake
             CROSS JOIN orchestrator_wake_execution attempt ON attempt.wake_id=wake.id
               AND attempt.attempt_number=wake.current_attempt
             CROSS JOIN execution execution ON execution.id=attempt.execution_id
               AND execution.task_id=wake.task_id
             CROSS JOIN domain_event event ON event.entity_id=execution.id
               AND event.entity_type='execution' AND event.scope_type='task'
               AND event.scope_id=wake.task_id
               AND ((execution.status='failed' AND event.event_type='execution.failed')
                 OR (execution.status='completed' AND event.event_type='execution.completed')
                 OR (execution.status='cancelled' AND event.event_type='execution.cancelled'))
             WHERE wake.state IN ('leased','start_requested','running','uncertain')
               AND attempt.state IN ('reserved','start_requested','running','uncertain')
             ORDER BY event.sequence LIMIT ?";
const RETRY_DELAY: Duration = Duration::seconds(15);
// A typed executor-unavailable failure without a usable provider retry_at
// still parks instead of spinning. The bound is a scheduling delay, not a
// retry budget; no counter is reset or refunded.
const AVAILABILITY_RETRY_DELAY: Duration = Duration::minutes(15);
const MAX_AUTOMATIC_ATTEMPTS: i64 = 3;
const MAX_CONTEXT_ROWS: i64 = 30;
const MAX_CONTEXT_BYTES: usize = 512 * 1024;
const MAX_ACTION_RESPONSE_BYTES: usize = 64 * 1024;
const POLICY_REF: &str = "forge.orchestrator.wake-policy";
const POLICY_VERSION: i64 = 2;
const POLICY_TEXT: &str = "v2: exact-task-role; active-members-only; mode-aware targeting; read-only installed Codex or Claude CLI; context<=524288B; response<=65536B; actions<=16; direct_work_units<=4; planned_work_units<=64; title<=512B; scope<=4096B; role<=128B; message<=8192B; proposal rationale<=8192B; exact-report review triage correct/recheck/human; protected actions only as proposals; no verdict waiver";
const MAX_POLICY_ACTIONS: usize = 16;
const MAX_POLICY_WORK_UNITS: usize = 4;

// Only this exact transactional guard is a known terminal correction rejection.
// Other constraint, locking and I/O errors retain their existing retry semantics.
fn normalize_correction_batch_rejection(error: ServiceError) -> ServiceError {
    match error {
        ServiceError::Db(db::DbError::Check(ref message))
            if message == "Review correction batch must bind its exact source, report, triage, scope, links and budget slot" =>
        {
            ServiceError::Coordination {
                code: "review.correction_batch_rejected",
                message: message.clone(),
            }
        }
        // These are deterministic authority fences, not transient SQLite
        // failures. Replaying a completed response cannot make an obsolete
        // range current. Close its request/wake without applying corrections
        // so the durable scanner can continue with the latest report.
        ServiceError::Db(db::DbError::Check(ref message))
            if matches!(message.as_str(),
                "coordinated recovery may correct only exact current correct findings"
                | "Coordinated range recovery requires the exact current authorized source and budget") =>
        {
            ServiceError::Coordination {
                code: "review.correction_source_rejected",
                message: message.clone(),
            }
        }
        other => other,
    }
}

fn current_policy_digest() -> String {
    hex::encode(sha2::Sha256::digest(POLICY_TEXT.as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorRun {
    pub claimed_events: usize,
    pub admitted_wakes: usize,
    pub processed_events: usize,
    pub dispatched_wakes: usize,
    pub retried_wakes: usize,
}

#[derive(Clone)]
pub struct OrchestratorRuntime {
    db: Arc<db::SqliteDb>,
    event_bus: Arc<EventBus>,
    task_service: Arc<TaskService>,
    gate_engine: crate::gate_engine::GateEngine,
    review_scheduler: Arc<crate::review_range::ReviewScheduler>,
    last_review_recovery: Arc<tokio::sync::Mutex<Option<tokio::time::Instant>>>,
    consumer_name: String,
    lease_owner: String,
    #[cfg(test)]
    pre_start_test_barrier: Option<(Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WakeSignal {
    work_unit_id: Option<String>,
    target: WakeTarget,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OrchestratorResponse {
    actions: Vec<OrchestratorAction>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum OrchestratorAction {
    Message {
        target: ActionTarget,
        work_unit_id: Option<String>,
        body: String,
    },
    Handoff {
        target: ActionTarget,
        work_unit_id: Option<String>,
        intent: HandoffIntent,
    },
    CreateWorkUnit {
        title: String,
        scope: String,
        role: String,
        parent_work_unit_id: Option<String>,
        assigned_actor: Option<ActionActorRef>,
        requires_integration: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review_subject: Option<api_types::CreateWorkUnitReviewSubjectRequest>,
    },
    RepairReviewReport {
        source_execution_id: String,
    },
    Proposal {
        target: ProposalTarget,
        action: String,
        reason: String,
        target_version: Option<i64>,
        target_digest: Option<String>,
    },
    /// Typed coordinator outputs (phase 1). They need a typed coordination
    /// request to anchor the check/decision, so the event-driven channel
    /// rejects them; they are applied in typed turns (`outputs`).
    RequestValidation(coordinator_outputs::RequestValidationOutput),
    AskHuman(coordinator_outputs::AskHumanOutput),
    ProposeReplan(coordinator_outputs::ProposeReplanOutput),
}

pub(crate) fn report_repair_action_digest(source_execution_id: &str) -> Result<String> {
    let action = OrchestratorAction::RepairReviewReport {
        source_execution_id: source_execution_id.to_owned(),
    };
    let bytes = serde_json::to_vec(&action)
        .map_err(|error| ServiceError::invalid_operation(error.to_string()))?;
    Ok(hex::encode(sha2::Sha256::digest(bytes)))
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
enum OrchestratorActionKind {
    Message,
    Handoff,
    CreateWorkUnit,
    Proposal,
    ReviewFindings,
    RepairReviewReport,
    RequestValidation,
    AskHuman,
    ProposeReplan,
    RequestRangeReview,
    MicroFix,
}

/// New output kinds explicitly allowed by a policy; `None` denies them.
fn coordinator_output_kinds(
    policy: &TaskRoleOrchestratorPolicy,
) -> Option<Vec<CoordinatorOutputKind>> {
    policy.allowed_actions.as_ref().map(|allowed| {
        allowed
            .iter()
            .filter_map(|kind| match kind {
                OrchestratorActionKind::RequestValidation => {
                    Some(CoordinatorOutputKind::RequestValidation)
                }
                OrchestratorActionKind::AskHuman => Some(CoordinatorOutputKind::AskHuman),
                OrchestratorActionKind::ProposeReplan => Some(CoordinatorOutputKind::ProposeReplan),
                OrchestratorActionKind::RequestRangeReview => {
                    Some(CoordinatorOutputKind::RequestRangeReview)
                }
                OrchestratorActionKind::MicroFix => Some(CoordinatorOutputKind::MicroFix),
                _ => None,
            })
            .collect()
    })
}

fn is_typed_triage_kind(kind: db::TaskCoordinationRequestKind) -> bool {
    matches!(
        kind,
        db::TaskCoordinationRequestKind::ReviewFindings
            | db::TaskCoordinationRequestKind::ValidationFindings
            | db::TaskCoordinationRequestKind::HumanDecisionResume
            | db::TaskCoordinationRequestKind::ExternalFeedback
    )
}

/// The only TaskRole policy understood by PR6. An empty object deliberately
/// retains the PR6 defaults. Unknown keys and schema versions are rejected by
/// this decoder so they cannot silently weaken dispatch or action checks.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct TaskRoleOrchestratorPolicy {
    schema_version: u32,
    automatic_orchestration: bool,
    allowed_actions: Option<Vec<OrchestratorActionKind>>,
    max_actions_per_execution: usize,
    max_work_unit_creations_per_execution: usize,
}

impl Default for TaskRoleOrchestratorPolicy {
    fn default() -> Self {
        Self {
            schema_version: 1,
            automatic_orchestration: true,
            allowed_actions: None,
            max_actions_per_execution: MAX_POLICY_ACTIONS,
            max_work_unit_creations_per_execution: MAX_POLICY_WORK_UNITS,
        }
    }
}

impl TaskRoleOrchestratorPolicy {
    pub(crate) fn parse(policy_json: &str) -> std::result::Result<Self, String> {
        let policy = serde_json::from_str::<Self>(policy_json)
            .map_err(|error| format!("TaskRole policy is not supported by PR6: {error}"))?;
        if policy.schema_version != 1 {
            return Err(format!(
                "TaskRole policy schema version {} is not supported by PR6",
                policy.schema_version
            ));
        }
        if policy.max_actions_per_execution > MAX_POLICY_ACTIONS {
            return Err(format!(
                "TaskRole policy max_actions_per_execution exceeds {MAX_POLICY_ACTIONS}"
            ));
        }
        if policy.max_work_unit_creations_per_execution > MAX_POLICY_WORK_UNITS {
            return Err(format!(
                "TaskRole policy max_work_unit_creations_per_execution exceeds {MAX_POLICY_WORK_UNITS}"
            ));
        }
        if let Some(actions) = policy.allowed_actions.as_ref() {
            let mut unique = HashSet::with_capacity(actions.len());
            if actions.iter().any(|action| !unique.insert(*action)) {
                return Err("TaskRole policy allowed_actions contains duplicates".to_owned());
            }
        }
        Ok(policy)
    }

    fn permits(&self, action: &OrchestratorAction) -> bool {
        let kind = action.policy_kind();
        if matches!(
            kind,
            OrchestratorActionKind::RequestValidation
                | OrchestratorActionKind::AskHuman
                | OrchestratorActionKind::ProposeReplan
                | OrchestratorActionKind::RequestRangeReview
                | OrchestratorActionKind::MicroFix
        ) {
            // Asymmetric rule: new kinds are never implied by an absent list.
            return self
                .allowed_actions
                .as_ref()
                .is_some_and(|allowed| allowed.contains(&kind));
        }
        self.allowed_actions
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&kind))
    }

    fn action_limit(&self) -> usize {
        self.max_actions_per_execution
            .min(MAX_ACTION_RESPONSE_ACTIONS)
    }

    fn work_unit_limit(&self) -> usize {
        self.max_work_unit_creations_per_execution
            .min(MAX_POLICY_WORK_UNITS)
    }

    fn context_value(&self) -> Value {
        json!({
            "schema_version": self.schema_version,
            "automatic_orchestration": self.automatic_orchestration,
            "allowed_actions": self.allowed_actions.as_ref(),
            "max_actions_per_execution": self.max_actions_per_execution,
            "max_work_unit_creations_per_execution": self.max_work_unit_creations_per_execution,
        })
    }

    pub(crate) fn permits_automatic_orchestration(&self) -> bool {
        self.automatic_orchestration
    }
}

const MAX_ACTION_RESPONSE_ACTIONS: usize = MAX_POLICY_ACTIONS;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ActionActorRef {
    actor_kind: String,
    actor_id: String,
}

impl ActionActorRef {
    fn into_domain(self) -> Result<ActorRef> {
        if self.actor_id.trim().is_empty() {
            return Err(invalid_action("assigned Actor id must not be empty"));
        }
        match self.actor_kind.as_str() {
            "human" => Ok(ActorRef::Human(self.actor_id)),
            "agent" => Ok(ActorRef::Agent(self.actor_id)),
            _ => Err(invalid_action("assigned Actor kind is unsupported")),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ActionTarget {
    Task,
    Actor {
        actor_kind: String,
        actor_id: String,
    },
    Role {
        task_role_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WakeTarget {
    Task,
    Actor(ActorRef),
    Role(String),
}

impl OrchestratorRuntime {
    pub fn new(
        db: Arc<db::SqliteDb>,
        event_bus: Arc<EventBus>,
        task_service: Arc<TaskService>,
    ) -> Self {
        Self {
            gate_engine: crate::gate_engine::GateEngine::new(
                Arc::clone(&db),
                Arc::clone(&event_bus),
            ),
            review_scheduler: Arc::new(
                crate::review_range::ReviewScheduler::new(
                    Arc::clone(&db),
                    task_service.workspace_root().to_path_buf(),
                )
                .with_event_bus(Arc::clone(&event_bus)),
            ),
            last_review_recovery: Arc::new(tokio::sync::Mutex::new(None)),
            db,
            event_bus,
            task_service,
            consumer_name: CONSUMER_NAME.to_owned(),
            lease_owner: Uuid::new_v4().to_string(),
            #[cfg(test)]
            pre_start_test_barrier: None,
        }
    }

    /// EventBus wakes the loop quickly, while the periodic durable scan covers
    /// restart, lag, and events committed before this subscriber existed.
    pub fn start(self: Arc<Self>, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut events = self.event_bus.subscribe();
            let mut fallback = tokio::time::interval(FALLBACK_POLL);
            fallback.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() { break; }
                    }
                    _ = fallback.tick() => self.run_logged().await,
                    hinted = events.recv() => match hinted {
                        Ok(event) if is_domain_event_hint(&event) => self.run_logged().await,
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Closed) => {},
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            tracing::warn!(skipped, "orchestrator event hint lagged; durable scan remains authoritative");
                            self.run_logged().await;
                        }
                    }
                }
            }
        })
    }

    async fn run_logged(&self) {
        if let Err(error) = self.run_once(100).await {
            tracing::warn!(consumer = %self.consumer_name, %error, "durable orchestrator run failed");
        }
    }

    pub async fn run_once(&self, limit: i64) -> Result<OrchestratorRun> {
        // Keep the orchestration state machine on the heap. This method is
        // awaited directly by the runtime loop and by integration tests; the
        // inline future would otherwise become part of every caller's stack.
        Box::pin(self.run_once_inner(limit)).await
    }

    async fn run_once_inner(&self, limit: i64) -> Result<OrchestratorRun> {
        // A terminal Execution is durable even if an earlier event or a
        // process interruption prevented its wake from being reconciled.
        // Reuse the exact original terminal event; replay is idempotent and
        // does not acknowledge or move the ordinary event cursor.
        Box::pin(self.recover_terminal_wakes(limit)).await?;
        // Range review recovery is a bounded durable scan. Event-triggered
        // runs can be frequent, so throttle the fallback scan independently;
        // matching events still reconcile promptly below.
        {
            let mut last_recovery = self.last_review_recovery.lock().await;
            let now = tokio::time::Instant::now();
            if last_recovery.is_none_or(|last| now.duration_since(last) >= REVIEW_RECOVERY_INTERVAL)
            {
                Box::pin(self.review_scheduler.recover(100)).await?;
                *last_recovery = Some(now);
            }
        }
        // Pending automatic rework is durable and remains pending across a
        // Task pause. The periodic run rechecks it after resume, even though
        // Task dispatch transitions are not EventBus-delivered.
        let rework = crate::task_rework::TaskReworkService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.event_bus),
        );
        Box::pin(rework.process_pending_automatic_rework(100)).await?;
        let quality = crate::task_quality::TaskQualityService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.event_bus),
        );
        Box::pin(quality.process_pending(100)).await?;
        let now = now_rfc3339();
        let events = DomainEventRepo::claim_event_batch(
            &*self.db,
            ClaimDomainEvents {
                consumer_name: self.consumer_name.clone(),
                lease_owner: self.lease_owner.clone(),
                now: now.clone(),
                leased_until: add_seconds(&now, EVENT_LEASE_SECONDS),
                limit: limit.clamp(1, 100),
            },
        )
        .await?;
        let claimed_events = events.len();
        let mut run = OrchestratorRun {
            claimed_events,
            admitted_wakes: 0,
            processed_events: 0,
            dispatched_wakes: 0,
            retried_wakes: 0,
        };

        for event in events {
            Box::pin(self.gate_engine.process_domain_event(&event)).await?;
            Box::pin(self.review_scheduler.process_domain_event(&event)).await?;
            let rework = crate::task_rework::TaskReworkService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            );
            Box::pin(rework.process_domain_event(&event)).await?;
            if event.event_type == "artifact.created" && event.entity_type == "artifact" {
                let coordination = crate::task_coordination::TaskCoordinationService::new(
                    Arc::clone(&self.db),
                    Arc::clone(&self.event_bus),
                );
                if let Err(error) = Box::pin(
                    coordination
                        .request_review_findings_for_report(&event.scope_id, &event.entity_id),
                )
                .await
                {
                    tracing::warn!(
                        task_id = %event.scope_id,
                        review_report_artifact_id = %event.entity_id,
                        %error,
                        "review findings request remains pending after a source-local error"
                    );
                }
            }
            let quality = crate::task_quality::TaskQualityService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            );
            Box::pin(quality.process_domain_event(&event)).await?;
            if event.event_type == "execution.completed" {
                Box::pin(
                    self.task_service
                        .complete_coordination_delivery_for_execution(&event.entity_id),
                )
                .await?;
            }
            let failure_retry = crate::task_failure_retry::TaskFailureRetryService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            );
            Box::pin(failure_retry.process_domain_event(&event)).await?;
            if Box::pin(self.reconcile_orchestrator_terminal(&event)).await? {
                // Orchestrator lifecycle is handled only for its exact source
                // wake. It never enters generic event classification.
            } else if let Some(signal) = Box::pin(self.classify_event(&event)).await? {
                run.admitted_wakes += Box::pin(self.admit_signal(&event, signal)).await?;
            }
            let dedupe_key = event.dedupe_key.clone().unwrap_or_else(|| event.id.clone());
            DomainEventRepo::complete_claimed_event(
                &*self.db,
                CompleteDomainEvent {
                    consumer_name: self.consumer_name.clone(),
                    lease_owner: self.lease_owner.clone(),
                    event_sequence: event.sequence,
                    event_id: event.id,
                    dedupe_key,
                    completed_at: now_rfc3339(),
                },
            )
            .await?;
            run.processed_events += 1;
        }

        // An artifact.created event may have added a pending intent above.
        // Process it after the whole claimed batch has been classified so a
        // crash/replay cannot make event ordering the source of authority.
        let rework = crate::task_rework::TaskReworkService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.event_bus),
        );
        Box::pin(rework.process_pending_automatic_rework(100)).await?;
        let review_findings = crate::task_coordination::TaskCoordinationService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.event_bus),
        )
        .with_workspace_root(self.task_service.workspace_root().to_path_buf());
        Box::pin(review_findings.process_pending_review_findings_requests(100)).await?;
        Box::pin(crate::review_report_repair::recover(
            &self.db,
            &self.event_bus,
        ))
        .await?;
        {
            // Terminal catalog checks and answered human decisions are durable
            // sources; the request is the receipt, so retries charge no turn.
            let coordination = crate::task_coordination::TaskCoordinationService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            );
            Box::pin(coordination.process_pending_validation_findings_requests(100)).await?;
            Box::pin(coordination.process_pending_human_decision_resumes(100)).await?;
        }
        {
            // Phase 2: trusted PR feedback, the effects of triaged feedback
            // and answered external-feedback decisions are durable sources
            // too. The effect scanners drive WorkUnit materialization and
            // convergence, so they carry the orchestrator WorkUnit service.
            let coordination = crate::task_coordination::TaskCoordinationService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            )
            .with_workspace_root(self.task_service.workspace_root().to_path_buf())
            .with_work_unit_service(Arc::new(self.task_service.orchestrator_work_unit_service()));
            Box::pin(coordination.process_integration_recoveries(100)).await?;
            Box::pin(coordination.process_pending_external_feedback_requests(100)).await?;
            Box::pin(coordination.process_pending_external_feedback_effects(100)).await?;
            Box::pin(coordination.process_external_feedback_decision_effects(100)).await?;
        }
        let quality = crate::task_quality::TaskQualityService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.event_bus),
        );
        Box::pin(quality.process_pending(100)).await?;

        run.admitted_wakes += Box::pin(self.recover_unlinked_review_findings_requests(100)).await?;
        run.processed_events +=
            Box::pin(self.recover_completed_review_findings_requests(100)).await?;
        run.admitted_wakes += Box::pin(self.recover_unlinked_new_kind_requests(100)).await?;
        run.admitted_wakes += Box::pin(self.recover_unlinked_batch_report_repairs(100)).await?;
        run.processed_events += Box::pin(self.recover_completed_new_kind_requests(100)).await?;

        for _ in 0..16 {
            match Box::pin(self.dispatch_one()).await? {
                DispatchOutcome::Idle => break,
                DispatchOutcome::Dispatched => run.dispatched_wakes += 1,
                DispatchOutcome::Retried => run.retried_wakes += 1,
            }
        }
        Ok(run)
    }

    async fn recover_terminal_wakes(&self, limit: i64) -> Result<()> {
        let event_ids: Vec<String> = sqlx::query_scalar(TERMINAL_WAKE_RECOVERY_SQL)
            .bind(limit.clamp(1, 100))
            .fetch_all(self.db.pool())
            .await?;
        for id in event_ids {
            if let Some(event) = DomainEventRepo::get_event(&*self.db, &id).await? {
                Box::pin(self.reconcile_orchestrator_terminal(&event)).await?;
            }
        }
        Ok(())
    }

    /// A request event may be acknowledged while a Task or Project batch is
    /// paused, before a wake can be admitted. Reuse its original durable event
    /// after resume rather than minting a new request or budget receipt.
    async fn recover_unlinked_review_findings_requests(&self, limit: i64) -> Result<usize> {
        let rows = sqlx::query(
            "SELECT event.id AS event_id
             FROM task_coordination_request request
             JOIN task_review_coordination_request_current current
               ON current.request_id=request.id
             JOIN domain_event event
               ON event.event_type='task.coordination_requested'
              AND event.entity_type='task_coordination_request'
              AND event.entity_id=request.id
             WHERE request.kind='review_findings' AND request.state='requested'
               AND request.wake_id IS NULL
             ORDER BY event.sequence LIMIT ?",
        )
        .bind(limit.clamp(1, 100))
        .fetch_all(self.db.pool())
        .await?;
        let mut admitted = 0;
        for row in rows {
            let event_id: String = row.try_get("event_id")?;
            let result = async {
                let Some(event) = DomainEventRepo::get_event(&*self.db, &event_id).await? else {
                    return Ok(0);
                };
                let Some(signal) = self.classify_event(&event).await? else {
                    return Ok(0);
                };
                self.admit_signal(&event, signal).await
            }
            .await;
            match result {
                Ok(count) => admitted += count,
                Err(error) => tracing::warn!(
                    event_id,
                    %error,
                    "unlinked ReviewFindings request remains pending after a source-local recovery error"
                ),
            }
        }
        Ok(admitted)
    }

    /// A batch-bound report repair whose event was acknowledged without a wake
    /// (batch pause, crash, or a version without this origin) reuses its exact
    /// durable event. Wake identity makes the replay idempotent.
    async fn recover_unlinked_batch_report_repairs(&self, limit: i64) -> Result<usize> {
        let mut admitted = 0;
        for event_id in self
            .db
            .list_unlinked_batch_report_repair_events(limit)
            .await?
        {
            let result = async {
                let Some(event) = DomainEventRepo::get_event(&*self.db, &event_id).await? else {
                    return Ok(0);
                };
                let Some(signal) = self.classify_event(&event).await? else {
                    return Ok(0);
                };
                self.admit_signal(&event, signal).await
            }
            .await;
            match result {
                Ok(count) => admitted += count,
                Err(error) => tracing::warn!(
                    event_id,
                    %error,
                    "batch review-report repair remains queued after a source-local recovery error"
                ),
            }
        }
        Ok(admitted)
    }

    /// `validation_findings` / `human_decision_resume` requests whose wake was
    /// not admitted (pause, crash): reuse the original durable request event.
    async fn recover_unlinked_new_kind_requests(&self, limit: i64) -> Result<usize> {
        let rows = sqlx::query(
            "SELECT event.id AS event_id
             FROM task_coordination_request request
             JOIN task_coordination c ON c.task_id=request.task_id
              AND c.authorization_version=request.authorization_version
              AND c.revoked_at IS NULL AND c.team_stale=0 AND c.mode!='manual'
             JOIN domain_event event
               ON event.event_type='task.coordination_requested'
              AND event.entity_type='task_coordination_request'
              AND event.entity_id=request.id
             WHERE request.kind IN ('validation_findings','human_decision_resume','external_feedback')
               AND request.state='requested' AND request.wake_id IS NULL
             ORDER BY event.sequence LIMIT ?",
        )
        .bind(limit.clamp(1, 100))
        .fetch_all(self.db.pool())
        .await?;
        let mut admitted = 0;
        for row in rows {
            let event_id: String = row.try_get("event_id")?;
            let result = async {
                let Some(event) = DomainEventRepo::get_event(&*self.db, &event_id).await? else {
                    return Ok(0);
                };
                let Some(signal) = self.classify_event(&event).await? else {
                    return Ok(0);
                };
                self.admit_signal(&event, signal).await
            }
            .await;
            match result {
                Ok(count) => admitted += count,
                Err(error) => tracing::warn!(
                    event_id,
                    %error,
                    "unlinked typed coordination request remains pending after a source-local recovery error"
                ),
            }
        }
        Ok(admitted)
    }

    /// Replay a completed `validation_findings` / `human_decision_resume`
    /// response through terminal reconciliation after a pause or restart.
    async fn recover_completed_new_kind_requests(&self, limit: i64) -> Result<usize> {
        let rows = sqlx::query(
            "SELECT event.id AS event_id
             FROM task_coordination_request request
             JOIN task_coordination c ON c.task_id=request.task_id
              AND c.authorization_version=request.authorization_version
              AND c.revoked_at IS NULL AND c.team_stale=0 AND c.mode!='manual'
             JOIN execution ON execution.id=request.execution_id
              AND execution.task_id=request.task_id AND execution.status='completed'
             JOIN domain_event event ON event.entity_type='execution'
              AND event.entity_id=execution.id AND event.event_type='execution.completed'
             WHERE request.kind IN ('validation_findings','human_decision_resume','external_feedback')
               AND request.state IN ('running','uncertain')
             ORDER BY event.sequence LIMIT ?",
        )
        .bind(limit.clamp(1, 100))
        .fetch_all(self.db.pool())
        .await?;
        let mut recovered = 0;
        for row in rows {
            let event_id: String = row.try_get("event_id")?;
            let result = async {
                let Some(event) = DomainEventRepo::get_event(&*self.db, &event_id).await? else {
                    return Ok(false);
                };
                self.reconcile_orchestrator_terminal(&event).await
            }
            .await;
            match result {
                Ok(true) => recovered += 1,
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    event_id,
                    %error,
                    "completed typed coordination response remains pending after a source-local recovery error"
                ),
            }
        }
        Ok(recovered)
    }

    /// Retry an already completed ReviewFindings Execution after a paused
    /// Task or Project batch resumes. This replays the persisted response
    /// through terminal reconciliation and never starts another provider.
    async fn recover_completed_review_findings_requests(&self, limit: i64) -> Result<usize> {
        let rows = sqlx::query(
            "SELECT event.id AS event_id
             FROM task_coordination_request request
             JOIN task_review_coordination_request_current current
               ON current.request_id=request.id
             JOIN execution ON execution.id=request.execution_id
              AND execution.task_id=request.task_id AND execution.status='completed'
             JOIN domain_event event ON event.entity_type='execution'
              AND event.entity_id=execution.id AND event.event_type='execution.completed'
             WHERE request.kind='review_findings' AND request.state IN ('running','uncertain')
             ORDER BY event.sequence LIMIT ?",
        )
        .bind(limit.clamp(1, 100))
        .fetch_all(self.db.pool())
        .await?;
        let mut recovered = 0;
        for row in rows {
            let event_id: String = row.try_get("event_id")?;
            let result = async {
                let Some(event) = DomainEventRepo::get_event(&*self.db, &event_id).await? else {
                    return Ok(false);
                };
                self.reconcile_orchestrator_terminal(&event).await
            }
            .await;
            match result {
                Ok(true) => recovered += 1,
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    event_id,
                    %error,
                    "completed ReviewFindings response remains pending after a source-local recovery error"
                ),
            }
        }
        Ok(recovered)
    }

    /// A formal review completion belongs to its exact typed triage circuit,
    /// including when that circuit failed. Do not admit a parallel generic turn.
    async fn work_unit_has_typed_review_source(
        &self,
        task_id: &str,
        work_unit_id: &str,
    ) -> Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM execution reviewer
                JOIN artifact_execution_producer producer
                  ON producer.execution_id=reviewer.id AND producer.task_id=reviewer.task_id
                JOIN artifact report ON report.id=producer.artifact_id
                  AND report.task_id=reviewer.task_id
                WHERE reviewer.task_id=? AND reviewer.work_unit_id=?
                  AND report.kind='review_report'
                  AND json_extract(report.content,'$.verdict')='request_changes'
                  AND (EXISTS(SELECT 1 FROM task_coordination_request request
                              WHERE request.task_id=report.task_id
                                AND request.kind='review_findings'
                                AND request.review_report_artifact_id=report.id)
                    OR EXISTS(SELECT 1 FROM task_review_coordination_source_current source
                              WHERE source.task_id=report.task_id AND source.report_id=report.id))
            )",
        )
        .bind(task_id)
        .bind(work_unit_id)
        .fetch_one(self.db.pool())
        .await?)
    }

    async fn ensure_generic_work_creation_has_no_review_owner(
        &self,
        wake: &OrchestratorWake,
    ) -> Result<()> {
        let pending: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_review_coordination_source_current WHERE task_id=?)",
        )
        .bind(&wake.task_id)
        .fetch_one(self.db.pool())
        .await?;
        let source = DomainEventRepo::get_event(&*self.db, &wake.event_id).await?;
        let owned_completion = match source {
            Some(event)
                if event.event_type == "work_unit.completed"
                    && event.entity_type == "work_unit" =>
            {
                self.work_unit_has_typed_review_source(&wake.task_id, &event.entity_id)
                    .await?
            }
            _ => false,
        };
        if pending || owned_completion {
            return Err(crate::task_coordination::output_not_permitted(
                "the exact ReviewFindings circuit owns this report; generic WorkUnit creation cannot replace its triage or linked corrections",
            ));
        }
        Ok(())
    }

    async fn classify_event(&self, event: &DomainEvent) -> Result<Option<WakeSignal>> {
        if event.scope_type != "task" || !wake_depth_allowed(event.causation_depth) {
            return Ok(None);
        }
        // A proven queue retirement already applied its full effect. Replaying
        // it as a new decision would consume one turn per obsolete correction.
        if event.actor_type == "system"
            && event.entity_type == "work_unit"
            && matches!(
                event.event_type.as_str(),
                "work_unit.cancelled" | "work_unit.dependency_removed"
            )
            && parse_payload(event).get("reason").and_then(Value::as_str)
                == Some(crate::task_dispatcher::RETIREMENT)
        {
            return Ok(None);
        }
        if crate::task_failure_retry::TaskFailureRetryService::source_event_has_retry_receipt(
            &self.db, &event.id,
        )
        .await?
        {
            // The exact retry receipt has its own task.rework_requested event.
            // Classifying both it and the source failure as independent wakes
            // can dispatch the Orchestrator twice for one failure.
            return Ok(None);
        }
        let task_id = event.scope_id.as_str();
        if event.event_type == "gate.evaluated" {
            if let Some(source_event_id) = event.causation_id.as_deref() {
                // An evaluation emitted while processing a failed fact is a
                // deterministic observation of that same failure. Once the
                // retry consumer has durably receipted the failure, let its
                // exact retry/exhaustion event own the orchestration outcome.
                if crate::task_failure_retry::TaskFailureRetryService::source_event_has_retry_receipt(
                    &self.db,
                    source_event_id,
                )
                .await?
                {
                    return Ok(None);
                }
            }
        }
        let Some(task) = TaskRepo::get_by_id(&*self.db, task_id, false).await? else {
            return Ok(None);
        };
        if task.id != event.scope_id {
            return Ok(None);
        }
        if event.event_type == "work_unit.completed"
            && event.entity_type == "work_unit"
            && Box::pin(self.work_unit_has_typed_review_source(task_id, &event.entity_id)).await?
        {
            return Ok(None);
        }
        if event.event_type == "task.review_triaged" {
            // The typed ReviewFindings request already owns this coordinator
            // turn. Its receipt event must not produce a generic second wake.
            return Ok(None);
        }
        if event.event_type == "execution.completed" && event.entity_type == "execution" {
            let typed_review_completion: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM artifact_execution_producer producer
                    JOIN artifact report ON report.id=producer.artifact_id
                     AND report.task_id=producer.task_id
                    WHERE producer.execution_id=? AND report.task_id=?
                      AND report.kind='review_report'
                      AND json_extract(report.content,'$.verdict')='request_changes'
                      AND (
                        EXISTS(SELECT 1 FROM task_coordination_request request
                               WHERE request.task_id=report.task_id
                                 AND request.kind='review_findings'
                                 AND request.review_report_artifact_id=report.id)
                        OR EXISTS(SELECT 1 FROM task_review_coordination_source_current source
                                  WHERE source.report_id=report.id
                                    AND source.producer_execution_id=producer.execution_id)
                      )
                )",
            )
            .bind(&event.entity_id)
            .bind(task_id)
            .fetch_one(self.db.pool())
            .await?;
            if typed_review_completion {
                // Its exact typed request owns this completion; do not also
                // dispatch a generic orchestration turn for the same report.
                return Ok(None);
            }
        }
        if event.event_type == "artifact.created" && event.entity_type == "artifact" {
            let typed_review_source: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM task_coordination_request request
                    WHERE request.task_id=? AND request.kind='review_findings'
                      AND request.review_report_artifact_id=?
                    UNION ALL
                    SELECT 1 FROM artifact report
                    JOIN task_rework_automation_intent intent
                      ON intent.task_id=report.task_id
                     AND intent.review_report_artifact_id=report.id
                     AND intent.state='pending'
                    JOIN task_coordination coordination ON coordination.task_id=report.task_id
                    WHERE report.id=? AND report.task_id=? AND report.kind='review_report'
                      AND json_extract(report.content,'$.verdict')='request_changes'
                      AND coordination.mode!='manual' AND coordination.revoked_at IS NULL
                      AND coordination.team_stale=0
                      AND COALESCE(json_extract(coordination.envelope_json,
                           '$.orchestrator_reviews_findings'),0)=1
                )",
            )
            .bind(task_id)
            .bind(&event.entity_id)
            .bind(&event.entity_id)
            .bind(task_id)
            .fetch_one(self.db.pool())
            .await?;
            if typed_review_source {
                return Ok(None);
            }
        }
        let coordination = TaskCoordinationRepo::get_task_coordination(&*self.db, task_id).await?;
        if let Some(c) = coordination.as_ref() {
            // The dispatcher integrates this correction and the range scheduler
            // requests independent review. Only the typed report needs triage.
            if c.mode == db::TaskCoordinationMode::PrepareAndExecute
                && matches!(
                    event.event_type.as_str(),
                    "execution.completed"
                        | "work_unit.completed"
                        | "work_unit.integration_succeeded"
                )
                && sqlx::query_scalar::<_, bool>(include_str!(
                    "orchestrator_runtime/correction_notification.sql"
                ))
                .bind(&event.id)
                .bind(task_id)
                .fetch_one(self.db.pool())
                .await?
            {
                return Ok(None);
            }
            let guided_defaults = serde_json::from_str::<Value>(&c.envelope_json)
                .ok()
                .and_then(|value| {
                    value
                        .get("orchestrator_reviews_findings")
                        .and_then(Value::as_bool)
                })
                .unwrap_or(false);
            if (c.coordinator_actor.is_some() || guided_defaults)
                && c.mode == db::TaskCoordinationMode::Manual
            {
                let dispatch = TaskLifecycleRepo::get_task_dispatch(&*self.db, task_id).await?;
                if dispatch.is_none_or(|d| d.state != db::TaskDispatchState::Running) {
                    return Ok(None);
                }
            }
            if c.mode != db::TaskCoordinationMode::Manual && event.event_type == "execution.started"
            {
                // Starting a worker does not require a cognitive coordinator turn.
                return Ok(None);
            }
            if c.mode != db::TaskCoordinationMode::Manual
                && matches!(
                    event.event_type.as_str(),
                    "orchestrator.task_role_changed"
                        | "orchestrator.membership_changed"
                        | "orchestrator.bootstrap_reconciled"
                )
            {
                // A guided Task captures its team at explicit authorization.
                // Do not replay earlier default-copy events as extra turns.
                return Ok(None);
            }
        }
        let signal = match event.event_type.as_str() {
            "execution.started"
            | "execution.completed"
            | "execution.failed"
            | "execution.stalled" => {
                let Some(execution) = ExecutionRepo::get_by_id(&*self.db, &event.entity_id).await?
                else {
                    return Ok(None);
                };
                if matches!(
                    event.event_type.as_str(),
                    "execution.completed"
                        | "execution.failed"
                        | "execution.stalled"
                        | "execution.cancelled"
                ) && !terminal_event_matches_execution(&event.event_type, &execution.status)
                {
                    return Ok(None);
                }
                if event.event_type == "execution.failed"
                    && executor_availability_hint(&execution)
                        != ExecutorAvailabilityHint::NotApplicable
                {
                    // Availability belongs to the exact worker retry/fallback
                    // circuit. It is not a cognitive failure to coordinate.
                    // Reclassifying at dispatch also retires historical queued
                    // wakes before reserving an attempt or charging a turn.
                    // Only the persisted typed route is authoritative here;
                    // error strings and harness names cannot suppress failures.
                    return Ok(None);
                }
                if !execution_lifecycle_is_orchestrator_wake(
                    &event.event_type,
                    &event.scope_id,
                    &execution.task_id,
                    crate::role_capabilities::execution_has_capability(
                        &self.db,
                        &execution.id,
                        api_types::TaskRoleCapability::Orchestration,
                    )
                    .await?,
                ) {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id: execution.work_unit_id,
                    target: WakeTarget::Task,
                }
            }
            "gate.evaluated" => {
                if event.entity_type != "gate_evaluation" {
                    return Ok(None);
                }
                let Some(evaluation) =
                    GateRepo::get_gate_evaluation(&*self.db, &event.entity_id).await?
                else {
                    return Ok(None);
                };
                let payload = parse_payload(event);
                if evaluation.task_id != task_id
                    || payload.get("evaluation_id").and_then(Value::as_str)
                        != Some(evaluation.id.as_str())
                    || payload.get("gate_id").and_then(Value::as_str)
                        != Some(evaluation.gate_id.as_str())
                    || payload.get("policy_revision").and_then(Value::as_i64)
                        != Some(evaluation.policy_revision)
                    || payload.get("input_digest").and_then(Value::as_str)
                        != Some(evaluation.input_digest.as_str())
                {
                    return Ok(None);
                }
                let Some(gate) = GateRepo::get_gate(&*self.db, &evaluation.gate_id).await? else {
                    return Ok(None);
                };
                if gate.task_id != task_id {
                    return Ok(None);
                }
                let work_unit_id = if gate.scope_kind == db::GateScopeKind::WorkUnit {
                    let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, &gate.scope_id).await?
                    else {
                        return Ok(None);
                    };
                    if unit.task_id != task_id {
                        return Ok(None);
                    }
                    Some(unit.id)
                } else {
                    None
                };
                WakeSignal {
                    work_unit_id,
                    target: WakeTarget::Task,
                }
            }
            "task.rework_requested" => {
                if !crate::task_failure_retry::TaskFailureRetryService::is_rework_request_event(
                    &self.db, event,
                )
                .await?
                    && crate::review_report_repair::context(&self.db, task_id, &event.id)
                        .await?
                        .is_none()
                {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id: None,
                    target: WakeTarget::Task,
                }
            }
            "micro_fix.bounds_exceeded" => {
                if event.entity_type != "micro_fix_receipt" {
                    return Ok(None);
                }
                let Some(receipt) =
                    db::MicroFixReceiptRepo::get_micro_fix_receipt(&*self.db, &event.entity_id)
                        .await?
                else {
                    return Ok(None);
                };
                let payload = parse_payload(event);
                if receipt.task_id != task_id
                    || receipt.bounds_outcome != db::MicroFixBoundsOutcome::BoundsExceeded
                    || receipt.bounds_violation.is_none()
                    || payload.get("micro_fix_receipt_id").and_then(Value::as_str)
                        != Some(receipt.id.as_str())
                    || payload.get("task_id").and_then(Value::as_str) != Some(task_id)
                {
                    return Ok(None);
                }
                let Some(coordination) =
                    TaskCoordinationRepo::get_task_coordination(&*self.db, task_id).await?
                else {
                    return Ok(None);
                };
                if coordination.mode == db::TaskCoordinationMode::Manual
                    || coordination.revoked_at.is_some()
                    || coordination.team_stale
                {
                    return Ok(None);
                }
                let Some(actor) = coordination.coordinator_actor else {
                    return Ok(None);
                };
                WakeSignal {
                    work_unit_id: None,
                    target: WakeTarget::Actor(actor),
                }
            }
            "work_unit.completed"
            | "work_unit.cancelled"
            | "work_unit.dependency_added"
            | "work_unit.dependency_removed"
            | "work_unit.allocation_changed"
            | "work_unit.integration_succeeded"
            | "work_unit.integration_conflicted"
            | "work_unit.integration_failed" => {
                if event.event_type == "work_unit.integration_conflicted"
                    && coordination.as_ref().is_some_and(|c| {
                        c.mode == db::TaskCoordinationMode::PrepareAndExecute
                            && c.revoked_at.is_none()
                            && !c.team_stale
                    })
                {
                    return Ok(None);
                }
                let (unit_id, unit_task) = if event.entity_type == "work_unit" {
                    let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, &event.entity_id).await?
                    else {
                        return Ok(None);
                    };
                    (unit.id, unit.task_id)
                } else if event.entity_type == "work_unit_integration" {
                    let payload = parse_payload(event);
                    let Some(unit_id) = payload.get("work_unit_id").and_then(Value::as_str) else {
                        return Ok(None);
                    };
                    let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, unit_id).await? else {
                        return Ok(None);
                    };
                    (unit.id, unit.task_id)
                } else {
                    return Ok(None);
                };
                if unit_task != task_id {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id: Some(unit_id),
                    target: WakeTarget::Task,
                }
            }
            "message.created" => {
                if event.entity_type != "message" {
                    return Ok(None);
                }
                let Some(message) =
                    CollaborationRepo::get_message(&*self.db, &event.entity_id).await?
                else {
                    return Ok(None);
                };
                if message.task_id != task_id {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id: message.work_unit_id,
                    target: target_from_collaboration(message.target),
                }
            }
            "handoff.created" | "handoff.status_changed" => {
                if event.entity_type != "handoff" {
                    return Ok(None);
                }
                let Some(handoff) =
                    CollaborationRepo::get_handoff(&*self.db, &event.entity_id).await?
                else {
                    return Ok(None);
                };
                if handoff.task_id != task_id {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id: handoff.work_unit_id,
                    target: target_from_collaboration(handoff.target),
                }
            }
            "proposal.created" => {
                if event.entity_type != "proposal" {
                    return Ok(None);
                }
                let Some(proposal) =
                    CollaborationRepo::get_proposal(&*self.db, &event.entity_id).await?
                else {
                    return Ok(None);
                };
                if proposal.task_id != task_id {
                    return Ok(None);
                }
                let work_unit_id = if proposal.target.kind == ProposalTargetKind::WorkUnit {
                    let Some(unit) =
                        WorkUnitRepo::get_by_id(&*self.db, &proposal.target.id).await?
                    else {
                        return Ok(None);
                    };
                    if unit.task_id != task_id {
                        return Ok(None);
                    }
                    Some(unit.id)
                } else {
                    None
                };
                WakeSignal {
                    work_unit_id,
                    target: WakeTarget::Task,
                }
            }
            "decision.recorded" => {
                if event.entity_type != "decision" {
                    return Ok(None);
                }
                let Some(decision) =
                    CollaborationRepo::get_decision(&*self.db, &event.entity_id).await?
                else {
                    return Ok(None);
                };
                if decision.task_id != task_id {
                    return Ok(None);
                }
                let Some(proposal) =
                    CollaborationRepo::get_proposal(&*self.db, &decision.proposal_id).await?
                else {
                    return Ok(None);
                };
                if proposal.task_id != task_id {
                    return Ok(None);
                }
                // An approved Task coordination plan is materialized only by
                // its deterministic plan path. Waking the event-driven
                // Orchestrator on this Decision would let it create unpinned
                // WorkUnits outside the approved plan and its workspace
                // preparation, racing materialization for Task authority.
                if proposal.action == crate::task_coordination::COORDINATION_PLAN_PROPOSAL_ACTION {
                    return Ok(None);
                }
                let work_unit_id = if proposal.target.kind == ProposalTargetKind::WorkUnit {
                    let Some(unit) =
                        WorkUnitRepo::get_by_id(&*self.db, &proposal.target.id).await?
                    else {
                        return Ok(None);
                    };
                    if unit.task_id != task_id {
                        return Ok(None);
                    }
                    Some(unit.id)
                } else {
                    None
                };
                WakeSignal {
                    work_unit_id,
                    target: WakeTarget::Actor(proposal.proposer),
                }
            }
            "task.autonomy_limits_changed" => {
                let Some(coordination) =
                    TaskCoordinationRepo::get_task_coordination(&*self.db, task_id).await?
                else {
                    return Ok(None);
                };
                let event_authorization_version =
                    serde_json::from_str::<Value>(&event.payload_json)
                        .ok()
                        .and_then(|payload| {
                            payload.get("authorization_version").and_then(Value::as_i64)
                        });
                if event_authorization_version != Some(coordination.authorization_version) {
                    return Ok(None);
                }
                let batch_scoped: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM project_plan_batch_coordination_authorization
                        WHERE task_id=? AND authorization_version=?
                    )",
                )
                .bind(task_id)
                .bind(coordination.authorization_version)
                .fetch_one(self.db.pool())
                .await?;
                // A Project batch owns continuations for its exact authorization.
                // The ProjectPlan scheduler will retry an exhausted-budget claim;
                // a generic wake here would lose the batch/request fence.
                if batch_scoped {
                    return Ok(None);
                }
                if coordination.mode == db::TaskCoordinationMode::Manual
                    || coordination.revoked_at.is_some()
                    || coordination.team_stale
                {
                    return Ok(None);
                }
                let Some(actor) = coordination.coordinator_actor else {
                    return Ok(None);
                };
                WakeSignal {
                    work_unit_id: None,
                    target: WakeTarget::Actor(actor),
                }
            }
            "artifact.created" => {
                let Some(report) =
                    CollaborationRepo::get_artifact(&*self.db, &event.entity_id).await?
                else {
                    return Ok(None);
                };
                if report.task_id != task_id || report.kind != db::ArtifactKind::ReviewReport {
                    return Ok(None);
                }
                if report
                    .execution_producer()
                    .is_some_and(|(_, actor)| matches!(actor, ActorRef::Agent(_)))
                {
                    // The completed Agent Execution owns the single wake. A
                    // report may be written before that Execution terminates.
                    return Ok(None);
                }
                let Some(coordination) =
                    TaskCoordinationRepo::get_task_coordination(&*self.db, task_id).await?
                else {
                    return Ok(None);
                };
                let enabled = serde_json::from_str::<Value>(&coordination.envelope_json)
                    .ok()
                    .and_then(|v| {
                        v.get("orchestrator_reviews_findings")
                            .and_then(Value::as_bool)
                    })
                    .unwrap_or(false);
                if !enabled
                    || coordination.mode == db::TaskCoordinationMode::Manual
                    || coordination.revoked_at.is_some()
                    || coordination.team_stale
                {
                    return Ok(None);
                }
                let Some(actor) = coordination.coordinator_actor else {
                    return Ok(None);
                };
                WakeSignal {
                    work_unit_id: None,
                    target: WakeTarget::Actor(actor),
                }
            }
            "task.coordination_requested" => {
                if event.entity_type != "task_coordination_request" {
                    return Ok(None);
                }
                let Some(request) = TaskCoordinationRepo::get_task_coordination_request(
                    &*self.db,
                    &event.entity_id,
                )
                .await?
                else {
                    return Ok(None);
                };
                if request.task_id != task_id
                    || !matches!(
                        request.state,
                        TaskCoordinationRequestState::Requested
                            | TaskCoordinationRequestState::Running
                    )
                {
                    return Ok(None);
                }
                if matches!(
                    TaskCoordinationRepo::project_plan_batch_coordination_request_state(
                        &*self.db,
                        &request.id,
                    )
                    .await?
                    .as_deref(),
                    Some("inactive")
                ) {
                    return Ok(None);
                }
                let Some(coordination) =
                    TaskCoordinationRepo::get_task_coordination(&*self.db, task_id).await?
                else {
                    return Ok(None);
                };
                if coordination.revoked_at.is_some()
                    || coordination.authorization_version != request.authorization_version
                    || coordination.coordinator_task_role_id.is_none()
                    || coordination
                        .coordinator_actor
                        .as_ref()
                        .is_none_or(|actor| actor.kind() != db::ActorKind::Agent)
                {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id: None,
                    target: WakeTarget::Actor(
                        coordination
                            .coordinator_actor
                            .clone()
                            .expect("coordinator checked above"),
                    ),
                }
            }
            "task.transitioned" | "task.updated" => {
                if event.entity_type != "task" || event.entity_id != task.id {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id: None,
                    target: WakeTarget::Task,
                }
            }
            "task.blocked" | "task.unblocked" | "task.failed" => {
                if event.entity_type != "task" || event.entity_id != task.id {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id: None,
                    target: WakeTarget::Task,
                }
            }
            "orchestrator.task_role_changed" => {
                if event.entity_type != "task_role" {
                    return Ok(None);
                }
                let Some(role) = TaskRoleRepo::get_by_id(&*self.db, &event.entity_id).await? else {
                    return Ok(None);
                };
                if role.task_id != task_id
                    || !crate::role_capabilities::current_task_role_has_capability(
                        &self.db,
                        &role.id,
                        api_types::TaskRoleCapability::Orchestration,
                    )
                    .await?
                {
                    return Ok(None);
                }
                let payload = parse_payload(event);
                if payload.get("task_role_version").and_then(Value::as_i64) != Some(role.version) {
                    return Ok(None);
                }
                let work_unit_id = payload
                    .get("work_unit_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let target = match (
                    payload.get("actor_kind").and_then(Value::as_str),
                    payload.get("actor_id").and_then(Value::as_str),
                ) {
                    (Some("human"), Some(actor_id)) => {
                        WakeTarget::Actor(ActorRef::Human(actor_id.to_owned()))
                    }
                    (Some("agent"), Some(actor_id)) => {
                        WakeTarget::Actor(ActorRef::Agent(actor_id.to_owned()))
                    }
                    (None, None) => WakeTarget::Role(role.id.clone()),
                    _ => return Ok(None),
                };
                if role.coordination_mode == Some(CoordinationMode::Partitioned) {
                    let Some(work_unit_id) = work_unit_id.as_deref() else {
                        return Ok(None);
                    };
                    let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, work_unit_id).await? else {
                        return Ok(None);
                    };
                    let WakeTarget::Actor(actor) = &target else {
                        return Ok(None);
                    };
                    if unit.task_id != task_id
                        || unit.role != role.role
                        || unit.assigned_actor.as_ref() != Some(actor)
                    {
                        return Ok(None);
                    }
                } else if work_unit_id.is_some() {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id,
                    target,
                }
            }
            "orchestrator.membership_changed" => {
                if event.entity_type != "role_membership" {
                    return Ok(None);
                }
                let Some(membership) = RoleMembershipRepo::get(&*self.db, &event.entity_id).await?
                else {
                    return Ok(None);
                };
                let payload = parse_payload(event);
                if payload.get("membership_version").and_then(Value::as_i64)
                    != Some(membership.version)
                {
                    return Ok(None);
                }
                let Some(role) =
                    TaskRoleRepo::get_by_id(&*self.db, &membership.task_role_id).await?
                else {
                    return Ok(None);
                };
                if role.task_id != task_id
                    || !crate::role_capabilities::current_task_role_has_capability(
                        &self.db,
                        &role.id,
                        api_types::TaskRoleCapability::Orchestration,
                    )
                    .await?
                {
                    return Ok(None);
                }
                let target = if membership.status == RoleMembershipStatus::Active {
                    WakeTarget::Actor(membership.actor_ref())
                } else {
                    WakeTarget::Role(role.id)
                };
                WakeSignal {
                    work_unit_id: None,
                    target,
                }
            }
            "orchestrator.bootstrap_reconciled" => {
                if event.entity_type != "task_role" {
                    return Ok(None);
                }
                let Some(role) = TaskRoleRepo::get_by_id(&*self.db, &event.entity_id).await? else {
                    return Ok(None);
                };
                let payload = parse_payload(event);
                if role.task_id != task_id
                    || !crate::role_capabilities::current_task_role_has_capability(
                        &self.db,
                        &role.id,
                        api_types::TaskRoleCapability::Orchestration,
                    )
                    .await?
                    || payload.get("task_role_id").and_then(Value::as_str) != Some(role.id.as_str())
                    || payload.get("bootstrap_version").and_then(Value::as_i64) != Some(1)
                {
                    return Ok(None);
                }
                let current_mode = role.coordination_mode.map(|mode| mode.to_string());
                let event_mode = payload
                    .get("coordination_mode")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if current_mode != event_mode {
                    return Ok(None);
                }
                let Some(actor_kind) = payload.get("actor_kind").and_then(Value::as_str) else {
                    return Ok(None);
                };
                let Some(actor_id) = payload.get("actor_id").and_then(Value::as_str) else {
                    return Ok(None);
                };
                let actor = match actor_kind {
                    "human" => ActorRef::Human(actor_id.to_owned()),
                    "agent" => ActorRef::Agent(actor_id.to_owned()),
                    _ => return Ok(None),
                };
                let work_unit_id = payload
                    .get("work_unit_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if role.coordination_mode == Some(CoordinationMode::Partitioned) {
                    let Some(work_unit_id) = work_unit_id.as_deref() else {
                        return Ok(None);
                    };
                    let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, work_unit_id).await? else {
                        return Ok(None);
                    };
                    if unit.task_id != task_id
                        || unit.role != role.role
                        || unit.assigned_actor.as_ref() != Some(&actor)
                    {
                        return Ok(None);
                    }
                } else if work_unit_id.is_some() {
                    return Ok(None);
                }
                WakeSignal {
                    work_unit_id,
                    target: WakeTarget::Actor(actor),
                }
            }
            _ => return Ok(None),
        };
        let signal = if let Some(c) = coordination.filter(|c| {
            c.mode != db::TaskCoordinationMode::Manual && c.revoked_at.is_none() && !c.team_stale
        }) {
            if matches!(signal.target, WakeTarget::Task) {
                if let Some(actor) = c.coordinator_actor {
                    WakeSignal {
                        work_unit_id: None,
                        target: WakeTarget::Actor(actor),
                    }
                } else {
                    signal
                }
            } else {
                signal
            }
        } else {
            signal
        };
        Ok(Some(signal))
    }

    async fn admit_signal(&self, event: &DomainEvent, signal: WakeSignal) -> Result<usize> {
        let task_id = event.scope_id.as_str();
        let event_role_id = match event.event_type.as_str() {
            "orchestrator.task_role_changed" | "orchestrator.bootstrap_reconciled" => {
                Some(event.entity_id.as_str().to_owned())
            }
            "orchestrator.membership_changed" => {
                RoleMembershipRepo::get(&*self.db, &event.entity_id)
                    .await?
                    .map(|membership| membership.task_role_id)
            }
            _ => None,
        };
        let unit = match signal.work_unit_id.as_deref() {
            Some(id) => {
                let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, id).await? else {
                    return Ok(0);
                };
                if unit.task_id != task_id {
                    return Ok(0);
                }
                Some(unit)
            }
            None => None,
        };
        let now = now_rfc3339();
        let policy_digest = current_policy_digest();
        let coordination_request = if event.event_type == "task.coordination_requested" {
            TaskCoordinationRepo::get_task_coordination_request(&*self.db, &event.entity_id).await?
        } else {
            None
        };
        let exact_batch_request = match coordination_request.as_ref() {
            Some(request) => {
                TaskCoordinationRepo::is_project_plan_batch_coordination_request(
                    &*self.db,
                    &request.id,
                )
                .await?
            }
            None => false,
        };
        let batch_scoped =
            TaskCoordinationRepo::has_current_project_plan_batch_coordination_authorization(
                &*self.db, task_id,
            )
            .await?;
        let exact_batch_repair = batch_scoped
            && self.batch_report_repair_state(event).await?
                == Some(db::BatchReportRepairState::Current);
        let current_coordination =
            TaskCoordinationRepo::get_task_coordination(&*self.db, task_id).await?;
        let guided_role_id=current_coordination.filter(|c|c.mode != db::TaskCoordinationMode::Manual && c.revoked_at.is_none() && !c.team_stale)
            .filter(|c|matches!(&signal.target,WakeTarget::Actor(actor) if Some(actor)==c.coordinator_actor.as_ref())).and_then(|c|c.coordinator_task_role_id);
        let coordination_role_id = if guided_role_id.is_some() {
            guided_role_id
        } else if matches!(
            event.event_type.as_str(),
            "artifact.created" | "task.autonomy_limits_changed"
        ) {
            TaskCoordinationRepo::get_task_coordination(&*self.db, task_id)
                .await?
                .and_then(|c| c.coordinator_task_role_id)
        } else if let Some(request) = coordination_request.as_ref() {
            TaskCoordinationRepo::get_task_coordination(&*self.db, task_id)
                .await?
                .and_then(|coordination| coordination.coordinator_task_role_id)
                .filter(|_| {
                    request.task_id == task_id
                        && matches!(
                            request.state,
                            TaskCoordinationRequestState::Requested
                                | TaskCoordinationRequestState::Running
                        )
                })
        } else {
            None
        };
        let mut admitted = 0;
        for role in TaskRoleRepo::list_by_task(&*self.db, task_id).await? {
            if event_role_id
                .as_deref()
                .is_some_and(|event_role_id| event_role_id != role.id)
                || coordination_role_id
                    .as_deref()
                    .is_some_and(|coordinator_role| coordinator_role != role.id)
                || !crate::role_capabilities::current_task_role_has_capability(
                    &self.db,
                    &role.id,
                    api_types::TaskRoleCapability::Orchestration,
                )
                .await?
                || unit.as_ref().is_some_and(|unit| unit.role != role.role)
            {
                continue;
            }
            let memberships = RoleMembershipRepo::list_by_role(&*self.db, &role.id, false).await?;
            let active: Vec<_> = memberships
                .into_iter()
                .filter(|membership| membership.status == RoleMembershipStatus::Active)
                .collect();
            let role_policy = TaskRoleOrchestratorPolicy::parse(&role.policy_json).ok();
            let targets = select_orchestrator_targets(
                role.coordination_mode,
                &role.id,
                &role.role,
                &active,
                unit.as_ref(),
                &signal.target,
            );
            for membership in targets {
                if batch_scoped
                    && !exact_batch_request
                    && !exact_batch_repair
                    && membership.actor_kind == ActorKind::Agent
                {
                    // A Project batch owns Agent orchestration turns through
                    // its exact coordination request or its exact queued
                    // invalid-report repair. Generic events have no
                    // batch receipt, so they cannot safely start an Agent
                    // Execution under the batch authorization.
                    continue;
                }
                if (event_is_authored_by_member(event, membership)
                    && !matches!(
                        event.event_type.as_str(),
                        "artifact.created"
                            | "execution.started"
                            | "execution.completed"
                            | "execution.failed"
                            | "execution.stalled"
                    ))
                    || (membership.actor_kind == ActorKind::Agent
                        && role_policy
                            .as_ref()
                            .is_some_and(|policy| !policy.permits_automatic_orchestration()))
                {
                    continue;
                }
                let id = new_uuid_v4();
                let input = CreateOrchestratorWake {
                    id,
                    event_id: event.id.clone(),
                    event_sequence: event.sequence,
                    task_id: task_id.to_owned(),
                    task_role_id: role.id.clone(),
                    coordination_mode: role.coordination_mode,
                    actor_kind: membership.actor_kind,
                    actor_id: membership.actor_id.clone(),
                    work_unit_id: signal.work_unit_id.clone(),
                    correlation_id: event.correlation_id.clone(),
                    causation_id: Some(event.id.clone()),
                    causation_depth: event.causation_depth,
                    policy_ref: POLICY_REF.to_owned(),
                    policy_version: POLICY_VERSION,
                    policy_digest: policy_digest.clone(),
                    task_role_version: role.version,
                    task_role_policy_json: role.policy_json.clone(),
                    coordination_request_id: (event.event_type == "task.coordination_requested"
                        && coordination_request
                            .as_ref()
                            .is_some_and(|request| request.id == event.entity_id))
                    .then(|| event.entity_id.clone()),
                    available_at: now.clone(),
                    created_at: now.clone(),
                    updated_at: now.clone(),
                };
                let inserted = if event.event_type == "task.autonomy_limits_changed" {
                    let Some(expected_authorization_version) =
                        serde_json::from_str::<Value>(&event.payload_json)
                            .ok()
                            .and_then(|payload| {
                                payload.get("authorization_version").and_then(Value::as_i64)
                            })
                    else {
                        continue;
                    };
                    OrchestratorWakeRepo::admit_task_autonomy_orchestrator_wake(
                        &*self.db,
                        input,
                        expected_authorization_version,
                    )
                    .await?
                } else {
                    OrchestratorWakeRepo::admit_orchestrator_wake(&*self.db, input).await?
                };
                if inserted {
                    admitted += 1;
                }
            }
        }
        Ok(admitted)
    }

    async fn batch_report_repair_state(
        &self,
        event: &DomainEvent,
    ) -> Result<Option<db::BatchReportRepairState>> {
        if event.event_type != "task.rework_requested" {
            return Ok(None);
        }
        Ok(self.db.batch_report_repair_state(&event.id).await?)
    }

    async fn dispatch_one(&self) -> Result<DispatchOutcome> {
        let now = now_rfc3339();
        let Some(wake) = OrchestratorWakeRepo::claim_orchestrator_wake(
            &*self.db,
            db::ClaimOrchestratorWake {
                lease_owner: self.lease_owner.clone(),
                now: now.clone(),
                leased_until: add_seconds(&now, WAKE_LEASE_SECONDS),
            },
        )
        .await?
        else {
            return Ok(DispatchOutcome::Idle);
        };
        let coordination_request =
            TaskCoordinationRepo::get_task_coordination_request_by_wake(&*self.db, &wake.id)
                .await?;
        if !wake_uses_current_policy(&wake) {
            self.fail_wake(
                &wake,
                "durable wake policy reference or digest is unsupported",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        let role = TaskRoleRepo::get_by_id(&*self.db, &wake.task_role_id).await?;
        let Some(role) = role.filter(|role| role.task_id == wake.task_id) else {
            self.fail_wake(&wake, "canonical TaskRole was removed or changed")
                .await?;
            return Ok(DispatchOutcome::Retried);
        };
        if !crate::role_capabilities::current_task_role_has_capability(
            &self.db,
            &role.id,
            api_types::TaskRoleCapability::Orchestration,
        )
        .await?
        {
            self.fail_wake(
                &wake,
                "orchestration capability was revoked after wake admission",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        if role.version != wake.task_role_version || role.policy_json != wake.task_role_policy_json
        {
            self.fail_wake(
                &wake,
                "TaskRole version or policy changed after wake admission",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        let role_policy = match TaskRoleOrchestratorPolicy::parse(&role.policy_json) {
            Ok(policy) => policy,
            Err(reason) => {
                self.fail_wake(&wake, &reason).await?;
                return Ok(DispatchOutcome::Retried);
            }
        };
        if wake.actor_kind == ActorKind::Agent && !role_policy.permits_automatic_orchestration() {
            self.fail_wake(
                &wake,
                "TaskRole policy disables automatic Agent orchestration",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        if role.coordination_mode != wake.coordination_mode {
            self.fail_wake(
                &wake,
                "orchestrator coordination mode changed after wake admission",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        let memberships = RoleMembershipRepo::list_by_role(&*self.db, &role.id, false).await?;
        if !memberships.iter().any(|member| {
            member.status == RoleMembershipStatus::Active
                && member.actor_kind == wake.actor_kind
                && member.actor_id == wake.actor_id
        }) {
            self.fail_wake(
                &wake,
                "target Actor is no longer an active orchestrator member",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        let source_event = DomainEventRepo::get_event(&*self.db, &wake.event_id).await?;
        let Some(source_event) = source_event.filter(|event| {
            event.sequence == wake.event_sequence
                && event.scope_type == "task"
                && event.scope_id == wake.task_id
        }) else {
            self.fail_wake(&wake, "durable wake cause no longer matches its Task scope")
                .await?;
            return Ok(DispatchOutcome::Retried);
        };
        let Some(signal) = self.classify_event(&source_event).await? else {
            self.fail_wake(&wake, "durable wake cause is no longer a supported signal")
                .await?;
            return Ok(DispatchOutcome::Retried);
        };
        if signal.work_unit_id != wake.work_unit_id {
            self.fail_wake(&wake, "durable wake WorkUnit context changed")
                .await?;
            return Ok(DispatchOutcome::Retried);
        }
        if wake.actor_kind == ActorKind::Agent {
            match self.batch_report_repair_state(&source_event).await? {
                Some(db::BatchReportRepairState::Waiting) => {
                    self.defer_wake(&wake, "Project batch is paused or its plan changed")
                        .await?;
                    return Ok(DispatchOutcome::Retried);
                }
                Some(db::BatchReportRepairState::Inactive) => {
                    self.fail_wake(&wake, "Project batch repair authority is no longer active")
                        .await?;
                    return Ok(DispatchOutcome::Retried);
                }
                Some(db::BatchReportRepairState::Current) | None => {}
            }
        }
        let mut coordination_request = coordination_request;
        if source_event.event_type == "task.coordination_requested" {
            // A coordination wake must never degrade to generic orchestration.
            // Recover a missing link from the durable event identity, and fail
            // closed when the exact request is absent, terminal, or bound to a
            // different wake.
            let mut request = match coordination_request.take() {
                Some(request) => Some(request),
                None => {
                    TaskCoordinationRepo::get_task_coordination_request(
                        &*self.db,
                        &source_event.entity_id,
                    )
                    .await?
                }
            };
            let Some(mut current) = request.take() else {
                self.fail_wake(&wake, "coordination wake has no durable request")
                    .await?;
                return Ok(DispatchOutcome::Retried);
            };
            if current.task_id != wake.task_id || current.id != source_event.entity_id {
                self.fail_wake(&wake, "coordination wake request identity changed")
                    .await?;
                return Ok(DispatchOutcome::Retried);
            }
            match current.wake_id.as_deref() {
                Some(linked) if linked == wake.id => {}
                Some(_) => {
                    self.fail_wake(&wake, "coordination request is linked to another wake")
                        .await?;
                    return Ok(DispatchOutcome::Retried);
                }
                None => {
                    TaskCoordinationRepo::link_task_coordination_request_wake(
                        &*self.db,
                        &current.id,
                        &wake.task_id,
                        &wake.id,
                    )
                    .await?;
                    let Some(linked) =
                        TaskCoordinationRepo::get_task_coordination_request(&*self.db, &current.id)
                            .await?
                    else {
                        self.fail_wake(&wake, "coordination request disappeared while repairing")
                            .await?;
                        return Ok(DispatchOutcome::Retried);
                    };
                    current = linked;
                    if current.wake_id.as_deref() != Some(wake.id.as_str())
                        || current.task_id != wake.task_id
                    {
                        self.fail_wake(
                            &wake,
                            "coordination request link changed under another writer",
                        )
                        .await?;
                        return Ok(DispatchOutcome::Retried);
                    }
                }
            }
            if !matches!(
                current.state,
                TaskCoordinationRequestState::Requested | TaskCoordinationRequestState::Running
            ) {
                self.fail_wake(&wake, "coordination request is no longer runnable")
                    .await?;
                return Ok(DispatchOutcome::Retried);
            }
            coordination_request = Some(current);
            if let Some(request) = coordination_request.as_ref() {
                match TaskCoordinationRepo::project_plan_batch_coordination_request_state(
                    &*self.db,
                    &request.id,
                )
                .await?
                .as_deref()
                {
                    Some("paused") => {
                        if self
                            .preserve_paused_review_findings_attempt(&wake, request)
                            .await?
                        {
                            return Ok(DispatchOutcome::Retried);
                        }
                        self.defer_wake(&wake, "Project batch is paused").await?;
                        return Ok(DispatchOutcome::Retried);
                    }
                    Some("inactive") => {
                        if request.state == TaskCoordinationRequestState::Requested {
                            let service = crate::task_coordination::TaskCoordinationService::new(
                                Arc::clone(&self.db),
                                Arc::clone(&self.event_bus),
                            );
                            service.mark_request_cancelled(request).await?;
                        }
                        self.fail_wake(
                            &wake,
                            "Project batch request authority is no longer active",
                        )
                        .await?;
                        return Ok(DispatchOutcome::Retried);
                    }
                    _ => {}
                }
            }
        }
        if let Some(request) = coordination_request.as_ref() {
            if TaskLifecycleRepo::get_task_dispatch(&*self.db, &request.task_id)
                .await?
                .is_some_and(|dispatch| dispatch.state == db::TaskDispatchState::Paused)
            {
                if self
                    .preserve_paused_review_findings_attempt(&wake, request)
                    .await?
                {
                    return Ok(DispatchOutcome::Retried);
                }
                self.defer_wake(&wake, "Task paused before Harness Start")
                    .await?;
                return Ok(DispatchOutcome::Retried);
            }
        }
        let unit = match wake.work_unit_id.as_deref() {
            Some(id) => WorkUnitRepo::get_by_id(&*self.db, id).await?,
            None => None,
        };
        let selected = select_orchestrator_targets(
            role.coordination_mode,
            &role.id,
            &role.role,
            &memberships,
            unit.as_ref(),
            &signal.target,
        );
        let selected_actor = selected
            .iter()
            .any(|member| member.actor_kind == wake.actor_kind && member.actor_id == wake.actor_id);
        let self_event = memberships.iter().any(|member| {
            member.status == RoleMembershipStatus::Active
                && member.actor_kind == wake.actor_kind
                && member.actor_id == wake.actor_id
                && event_is_authored_by_member(&source_event, member)
        });
        if !selected_actor || self_event {
            self.fail_wake(
                &wake,
                "wake Actor is no longer selected by the exact targeting policy",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        if wake.actor_kind == ActorKind::Human {
            OrchestratorWakeRepo::transition_orchestrator_wake(
                &*self.db,
                db::TransitionOrchestratorWake {
                    id: wake.id,
                    expected_state: Some(OrchestratorWakeState::Leased),
                    lease_owner: Some(self.lease_owner.clone()),
                    state: OrchestratorWakeState::AwaitingHuman,
                    available_at: None,
                    current_attempt: None,
                    last_error: None,
                    updated_at: now_rfc3339(),
                },
            )
            .await?;
            return Ok(DispatchOutcome::Dispatched);
        }
        let agent = match AgentRepo::get_by_id(&*self.db, &wake.actor_id).await? {
            Some(agent) => agent,
            None => {
                self.fail_wake(&wake, "active Agent membership has no Agent record")
                    .await?;
                return Ok(DispatchOutcome::Retried);
            }
        };
        if compute_effective_status(&self.db, &agent).await? != EffectiveStatus::Active
            || !has_running_execution_capacity(&self.db, &agent).await?
        {
            self.defer_wake(&wake, "Agent is temporarily unavailable or at capacity")
                .await?;
            return Ok(DispatchOutcome::Retried);
        }
        if agent.backend_kind == "native" || agent.executor_type != "codex" {
            let reason = "automatic PR6 dispatch requires a Codex CLI Agent with native read-only sandbox capability";
            if let Some(request) = coordination_request.as_ref() {
                let coordination = crate::task_coordination::TaskCoordinationService::new(
                    Arc::clone(&self.db),
                    Arc::clone(&self.event_bus),
                );
                coordination
                    .mark_request_failed(
                        request,
                        "coordination.coordinator_harness_unsupported",
                        reason,
                    )
                    .await?;
            }
            self.fail_wake(&wake, reason).await?;
            return Ok(DispatchOutcome::Retried);
        }
        if let Some(request) = coordination_request.as_ref() {
            let coordination = crate::task_coordination::TaskCoordinationService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            );
            if let Err(error) = coordination.validate_turn_authority(request).await {
                let reason = error.to_string();
                let code = match &error {
                    ServiceError::Coordination { code, .. } => *code,
                    _ => "coordination.authorization_stale",
                };
                coordination
                    .mark_request_failed(request, code, &reason)
                    .await
                    .ok();
                self.fail_wake(&wake, &reason).await?;
                return Ok(DispatchOutcome::Retried);
            }
        }

        let context = match self
            .build_context(
                &wake,
                &role,
                &memberships,
                &role_policy,
                coordination_request.as_ref(),
            )
            .await
        {
            Ok(context) => context,
            Err(error) => {
                let reason = format!("orchestrator context load failed: {error}");
                match error {
                    ServiceError::InvalidOperation { .. }
                    | ServiceError::AuthorizationDenied { .. }
                    | ServiceError::NotFound { .. }
                    | ServiceError::Conflict(_) => {
                        self.fail_context(&wake, coordination_request.as_ref(), &reason)
                            .await?
                    }
                    transient => {
                        self.defer_wake(
                            &wake,
                            &format!("orchestrator context load deferred: {transient}"),
                        )
                        .await?
                    }
                }
                return Ok(DispatchOutcome::Retried);
            }
        };
        let context_bytes = serde_json::to_vec(&context).map_err(|error| {
            ServiceError::invalid_operation(format!("serialize orchestrator context: {error}"))
        })?;
        if context_bytes.len() > MAX_CONTEXT_BYTES {
            self.fail_context(
                &wake,
                coordination_request.as_ref(),
                "orchestrator context exceeds the 512 KiB policy limit",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        let prompt = if let Some(request) = coordination_request.as_ref() {
            crate::task_coordination::TaskCoordinationService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            )
            .render_turn_prompt(request, &context)
            .await?
        } else {
            render_orchestrator_prompt(&wake, &context)
        };
        let reserved = OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
            &*self.db,
            db::ReserveOrchestratorWakeExecution {
                wake_id: wake.id.clone(),
                lease_owner: self.lease_owner.clone(),
                execution_id: new_uuid_v4(),
                now: now_rfc3339(),
            },
        )
        .await?;
        match reserved.state.as_str() {
            "start_requested" | "running" | "uncertain" => {
                self.make_uncertain(&wake, &reserved, "prior harness start outcome is ambiguous")
                    .await?;
                return Ok(DispatchOutcome::Retried);
            }
            "reserved" => {}
            _ => {
                self.fail_wake(&wake, "unknown durable Execution attempt state")
                    .await?;
                return Ok(DispatchOutcome::Retried);
            }
        }
        let Some(wake) = OrchestratorWakeRepo::get_orchestrator_wake(&*self.db, &wake.id).await?
        else {
            return Err(ServiceError::invalid_operation(
                "durable orchestrator wake disappeared after Execution reservation",
            ));
        };
        if wake.state != OrchestratorWakeState::Leased
            || wake.lease_owner.as_deref() != Some(self.lease_owner.as_str())
            || wake.current_attempt != Some(reserved.attempt_number)
        {
            self.make_uncertain(
                &wake,
                &reserved,
                "wake lease or reserved attempt changed after reservation",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        let execution = match ExecutionRepo::get_by_id(&*self.db, &reserved.execution_id).await? {
            Some(execution) => execution,
            None => match self
                .task_service
                .dispatch_orchestrator_execution(&wake, &reserved, &self.lease_owner, prompt)
                .await
            {
                Ok(execution) => execution,
                Err(error) => {
                    let reason = error.to_string();
                    match error {
                        ServiceError::Db(db::DbError::CoordinationTurnBudgetExhausted) => {
                            self.fail_wake(&wake, &reason).await?;
                        }
                        ServiceError::InvalidOperation { .. }
                        | ServiceError::AuthorizationDenied { .. }
                        | ServiceError::NotFound { .. }
                        | ServiceError::Conflict(_) => {
                            self.fail_wake(
                                &wake,
                                &format!("Execution admission rejected: {reason}"),
                            )
                            .await?;
                        }
                        transient => {
                            self.defer_wake(
                                &wake,
                                &format!("Execution admission deferred: {transient}"),
                            )
                            .await?;
                        }
                    }
                    return Ok(DispatchOutcome::Retried);
                }
            },
        };
        let execution_has_orchestration = crate::role_capabilities::execution_has_capability(
            &self.db,
            &execution.id,
            api_types::TaskRoleCapability::Orchestration,
        )
        .await?;
        let exact_execution_role =
            db::ExecutionTaskRoleAuthorityRepo::get_by_execution_id(&*self.db, &execution.id)
                .await?
                .is_some_and(|authority| authority.task_role_id == wake.task_role_id);
        if execution.status != ExecutionStatus::Running
            || execution.task_id != wake.task_id
            || execution.workspace_id.is_some()
            || !execution_has_orchestration
            || !exact_execution_role
            || execution.actor_ref() != Some(ActorRef::Agent(wake.actor_id.clone()))
        {
            self.make_uncertain(
                &wake,
                &reserved,
                "reserved Execution is incompatible with its wake",
            )
            .await?;
            return Ok(DispatchOutcome::Retried);
        }
        if let Some(request) = coordination_request.as_ref() {
            let coordination = crate::task_coordination::TaskCoordinationService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            );
            if let Err(error) = coordination
                .mark_turn_started(request, &wake.id, &execution.id)
                .await
            {
                let batch_bound = TaskCoordinationRepo::is_project_plan_batch_coordination_request(
                    &*self.db,
                    &request.id,
                )
                .await?;
                if batch_bound {
                    let reason = format!(
                        "Project batch coordinator request could not record its exact running attempt: {error}"
                    );
                    let batch_state =
                        TaskCoordinationRepo::project_plan_batch_coordination_request_state(
                            &*self.db,
                            &request.id,
                        )
                        .await?;
                    self.fail_start_execution_if_running(&execution, &reason)
                        .await?;
                    let failed_attempt =
                        OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                            &*self.db,
                            db::TransitionOrchestratorWakeExecution {
                                wake_id: wake.id.clone(),
                                attempt_number: reserved.attempt_number,
                                execution_id: reserved.execution_id.clone(),
                                lease_owner: Some(self.lease_owner.clone()),
                                expected_state: Some("reserved".to_owned()),
                                state: "failed".to_owned(),
                                last_error: Some(Some(reason.clone())),
                                updated_at: now_rfc3339(),
                            },
                        )
                        .await?;
                    if !failed_attempt {
                        self.make_uncertain(
                            &wake,
                            &reserved,
                            "batch coordinator attempt changed before its pre-Start failure was recorded",
                        )
                        .await?;
                        return Ok(DispatchOutcome::Retried);
                    }
                    if batch_state.as_deref() == Some("paused") {
                        self.defer_wake_after_no_attempt(
                            &wake,
                            "Project batch paused before Harness Start",
                        )
                        .await?;
                    } else {
                        if let Err(mark_error) = coordination
                            .mark_request_failed(request, "project_plan_batch_inactive", &reason)
                            .await
                        {
                            tracing::warn!(
                                task_id = %wake.task_id,
                                request_id = %request.id,
                                %mark_error,
                                "failed to terminalize batch coordination request before Harness Start"
                            );
                        }
                        self.fail_wake(&wake, &reason).await?;
                    }
                    return Ok(DispatchOutcome::Retried);
                }
                let reason = format!(
                    "coordination request could not record its exact running attempt before Harness Start: {error}"
                );
                self.fail_start_execution_if_running(&execution, &reason)
                    .await?;
                let failed_attempt = OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                    &*self.db,
                    db::TransitionOrchestratorWakeExecution {
                        wake_id: wake.id.clone(),
                        attempt_number: reserved.attempt_number,
                        execution_id: reserved.execution_id.clone(),
                        lease_owner: Some(self.lease_owner.clone()),
                        expected_state: Some("reserved".to_owned()),
                        state: "failed".to_owned(),
                        last_error: Some(Some(reason.clone())),
                        updated_at: now_rfc3339(),
                    },
                )
                .await?;
                if !failed_attempt {
                    self.make_uncertain(
                        &wake,
                        &reserved,
                        "coordination request attempt changed before its pre-Start failure was recorded",
                    )
                    .await?;
                    return Ok(DispatchOutcome::Retried);
                }
                self.defer_wake_after_no_attempt(&wake, &reason).await?;
                return Ok(DispatchOutcome::Retried);
            }
        }
        if !OrchestratorWakeRepo::transition_orchestrator_wake_execution(
            &*self.db,
            db::TransitionOrchestratorWakeExecution {
                wake_id: wake.id.clone(),
                attempt_number: reserved.attempt_number,
                execution_id: reserved.execution_id.clone(),
                lease_owner: Some(self.lease_owner.clone()),
                expected_state: Some("reserved".to_owned()),
                state: "start_requested".to_owned(),
                last_error: None,
                updated_at: now_rfc3339(),
            },
        )
        .await?
        {
            self.defer_wake(&wake, "wake lease changed before Harness Start")
                .await?;
            return Ok(DispatchOutcome::Retried);
        }
        #[cfg(test)]
        if let Some((reached, release)) = self.pre_start_test_barrier.as_ref() {
            reached.wait().await;
            release.wait().await;
        }
        let start_result = self.task_service.start_execution(&execution.id).await;
        let start_result_accepted = matches!(&start_result, Ok(result) if result.accepted);
        let start_result_rejected = matches!(&start_result, Ok(result) if !result.accepted);
        let receipt_evidence = self.provider_start_receipt_evidence(&execution).await?;
        match receipt_evidence {
            ProviderStartReceiptEvidence::Accepted if start_result_accepted => {
                let execution_is_running = ExecutionRepo::get_by_id(&*self.db, &execution.id)
                    .await?
                    .is_some_and(|current| current.status == ExecutionStatus::Running);
                if execution_is_running
                    && self
                        .resolve_start_disposition(&wake, &reserved, "running", None)
                        .await?
                {
                    Ok(DispatchOutcome::Dispatched)
                } else {
                    self.make_uncertain(
                        &wake,
                        &reserved,
                        "provider accepted Start but its exact Running Execution or Wake lease changed before durable resolution",
                    )
                    .await?;
                    Ok(DispatchOutcome::Retried)
                }
            }
            ProviderStartReceiptEvidence::Rejected if !start_result_accepted => {
                self.fail_start_execution_if_running(
                    &execution,
                    "provider deterministically rejected Start",
                )
                .await?;
                self.resolve_start_disposition(
                    &wake,
                    &reserved,
                    "failed",
                    Some("provider deterministically rejected Start"),
                )
                .await?;
                Ok(DispatchOutcome::Retried)
            }
            evidence @ (ProviderStartReceiptEvidence::NoAttempt
            | ProviderStartReceiptEvidence::IncoherentWithoutAttempt) => {
                let reason = if start_result_rejected {
                    "Start was rejected or cancelled before any external attempt"
                } else {
                    "Start ended before any durable external attempt"
                };
                if let Some(request) = coordination_request.as_ref() {
                    if TaskCoordinationRepo::is_project_plan_batch_coordination_request(
                        &*self.db,
                        &request.id,
                    )
                    .await?
                    {
                        let batch_state =
                            TaskCoordinationRepo::project_plan_batch_coordination_request_state(
                                &*self.db,
                                &request.id,
                            )
                            .await?;
                        self.fail_start_execution_if_running(&execution, reason)
                            .await?;
                        if batch_state.as_deref() == Some("paused") {
                            let failed_attempt =
                                OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                                    &*self.db,
                                    db::TransitionOrchestratorWakeExecution {
                                        wake_id: wake.id.clone(),
                                        attempt_number: reserved.attempt_number,
                                        execution_id: reserved.execution_id.clone(),
                                        lease_owner: Some(self.lease_owner.clone()),
                                        expected_state: Some("start_requested".to_owned()),
                                        state: "failed".to_owned(),
                                        last_error: Some(Some(reason.to_owned())),
                                        updated_at: now_rfc3339(),
                                    },
                                )
                                .await?;
                            if !failed_attempt {
                                self.make_uncertain(
                                    &wake,
                                    &reserved,
                                    "paused batch coordinator attempt changed before its no-Start result was recorded",
                                )
                                .await?;
                                return Ok(DispatchOutcome::Retried);
                            }
                            if evidence == ProviderStartReceiptEvidence::NoAttempt {
                                self.defer_wake_after_no_attempt(
                                    &wake,
                                    "Project batch paused before Harness Start",
                                )
                                .await?;
                            } else {
                                self.defer_wake(
                                    &wake,
                                    "Project batch paused before Harness Start with incoherent receipt evidence",
                                )
                                .await?;
                            }
                        } else {
                            let coordination =
                                crate::task_coordination::TaskCoordinationService::new(
                                    Arc::clone(&self.db),
                                    Arc::clone(&self.event_bus),
                                );
                            let current_request =
                                TaskCoordinationRepo::get_task_coordination_request(
                                    &*self.db,
                                    &request.id,
                                )
                                .await?
                                .ok_or_else(|| {
                                    ServiceError::not_found(
                                        "task_coordination_request",
                                        request.id.clone(),
                                    )
                                })?;
                            coordination
                                .mark_request_failed(
                                    &current_request,
                                    "project_plan_batch_inactive",
                                    reason,
                                )
                                .await?;
                            self.resolve_start_disposition(
                                &wake,
                                &reserved,
                                "failed",
                                Some(reason),
                            )
                            .await?;
                        }
                        return Ok(DispatchOutcome::Retried);
                    }
                }
                // A pause can win after admission even for ordinary event
                // wakes. Preserve only a proven NoAttempt for the next resume.
                if evidence == ProviderStartReceiptEvidence::NoAttempt
                    && (TaskLifecycleRepo::get_task_dispatch(&*self.db, &wake.task_id)
                        .await?
                        .is_some_and(|dispatch| dispatch.state == db::TaskDispatchState::Paused)
                        || self.batch_report_repair_state(&source_event).await?
                            == Some(db::BatchReportRepairState::Waiting))
                {
                    self.fail_start_execution_if_running(&execution, reason)
                        .await?;
                    let failed_attempt =
                        OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                            &*self.db,
                            db::TransitionOrchestratorWakeExecution {
                                wake_id: wake.id.clone(),
                                attempt_number: reserved.attempt_number,
                                execution_id: reserved.execution_id.clone(),
                                lease_owner: Some(self.lease_owner.clone()),
                                expected_state: Some("start_requested".to_owned()),
                                state: "failed".to_owned(),
                                last_error: Some(Some(reason.to_owned())),
                                updated_at: now_rfc3339(),
                            },
                        )
                        .await?;
                    if !failed_attempt {
                        self.make_uncertain(
                            &wake,
                            &reserved,
                            "paused task coordinator attempt changed before its no-Start result was recorded",
                        )
                        .await?;
                        return Ok(DispatchOutcome::Retried);
                    }
                    self.defer_wake_after_no_attempt(&wake, "Task paused before Harness Start")
                        .await?;
                    return Ok(DispatchOutcome::Retried);
                }
                self.fail_start_execution_if_running(&execution, reason)
                    .await?;
                self.resolve_start_disposition(&wake, &reserved, "failed", Some(reason))
                    .await?;
                Ok(DispatchOutcome::Retried)
            }
            evidence @ (ProviderStartReceiptEvidence::Accepted
            | ProviderStartReceiptEvidence::Rejected
            | ProviderStartReceiptEvidence::Uncertain
            | ProviderStartReceiptEvidence::AttemptedWithoutOutcome
            | ProviderStartReceiptEvidence::IncoherentWithAttempt) => {
                let reason = match &start_result {
                    Ok(result) if result.accepted => {
                        "provider Start response conflicts with its durable receipt"
                    }
                    Ok(_) => {
                        "provider rejected Start after an attempt with conflicting durable evidence"
                    }
                    Err(error) => {
                        tracing::warn!(
                            execution_id = %execution.id,
                            %error,
                            evidence = ?evidence,
                            "provider Start did not resolve to a durable accepted or rejected receipt"
                        );
                        "provider Start may have reached the external provider without a coherent durable outcome"
                    }
                };
                self.make_uncertain(&wake, &reserved, reason).await?;
                Ok(DispatchOutcome::Retried)
            }
        }
    }

    async fn build_context(
        &self,
        wake: &OrchestratorWake,
        role: &TaskRole,
        memberships: &[RoleMembership],
        role_policy: &TaskRoleOrchestratorPolicy,
        coordination_request: Option<&db::TaskCoordinationRequest>,
    ) -> Result<Value> {
        if let Some(request) =
            coordination_request.filter(|request| is_typed_triage_kind(request.kind))
        {
            return self
                .build_review_findings_context(wake, role, memberships, role_policy, request)
                .await;
        }
        let task = TaskRepo::get_by_id(&*self.db, &wake.task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", wake.task_id.clone()))?;
        let event = DomainEventRepo::get_event(&*self.db, &wake.event_id)
            .await?
            .ok_or_else(|| ServiceError::not_found("domain_event", wake.event_id.clone()))?;
        let units = if let Some(id) = wake.work_unit_id.as_deref() {
            WorkUnitRepo::get_by_id(&*self.db, id)
                .await?
                .filter(|unit| unit.task_id == task.id)
                .into_iter()
                .collect::<Vec<_>>()
        } else {
            WorkUnitRepo::list_by_task(&*self.db, &task.id)
                .await?
                .into_iter()
                .take(MAX_CONTEXT_ROWS as usize)
                .collect()
        };
        let mut unit_context = Vec::new();
        for unit in units {
            let dependencies = WorkUnitRepo::list_dependencies(&*self.db, &unit.id).await?;
            let integrations = WorkUnitRepo::list_integrations(&*self.db, &unit.id).await?;
            let dependencies_satisfied = dependencies.iter().all(|dependency| dependency.satisfied);
            let active_execution_ids =
                WorkUnitRepo::list_active_execution_ids(&*self.db, &unit.id).await?;
            let scope_ready = unit.status == WorkUnitStatus::Open
                && dependencies_satisfied
                && active_execution_ids.is_empty();
            let dependencies_json = dependencies
                .iter()
                .map(|dependency| {
                    json!({
                        "work_unit_id": dependency.work_unit_id,
                        "depends_on_work_unit_id": dependency.depends_on_work_unit_id,
                        "satisfied": dependency.satisfied,
                    })
                })
                .collect::<Vec<_>>();
            let integrations_json = integrations
                .iter()
                .map(|integration| {
                    json!({
                        "id": integration.id,
                        "execution_id": integration.execution_id,
                        "source_sha": integration.source_sha,
                        "target_before_sha": integration.target_before_sha,
                        "target_after_sha": integration.target_after_sha,
                        "outcome": integration.outcome.to_string(),
                        "conflict_metadata": integration.conflict_metadata_json.as_ref().map(|value| truncate(value, 4096)),
                        "finished_at": integration.finished_at,
                    })
                })
                .collect::<Vec<_>>();
            unit_context.push(json!({
                "id": unit.id,
                "task_id": unit.task_id,
                "parent_work_unit_id": unit.parent_work_unit_id,
                "title": truncate(&unit.title, 512),
                "scope": truncate(&unit.scope, 4096),
                "status": unit.status.to_string(),
                "role": unit.role,
                "assigned_actor": unit.assigned_actor,
                "requires_integration": unit.requires_integration,
                "version": unit.version,
                "dependencies_satisfied": dependencies_satisfied,
                "active_execution_ids": active_execution_ids,
                "scope_ready": scope_ready,
                "dependencies": dependencies_json,
                "integrations": integrations_json,
            }));
        }
        let page = recent_page(MAX_CONTEXT_ROWS);
        let task_integration_workspace = if let Some(repository_set) =
            TaskRepositorySetRepo::get_current(&*self.db, &task.id).await?
        {
            if let Some(primary_repo_id) = repository_set
                .repositories
                .iter()
                .find(|repository| repository.role == db::TaskRepositoryRole::Primary)
                .map(|repository| repository.repo_id.as_str())
            {
                WorkspaceRepo::get_integration_by_task_repo(&*self.db, &task.id, primary_repo_id)
                    .await?
            } else {
                None
            }
        } else {
            None
        };
        let work_unit_workspaces = match wake.work_unit_id.as_deref() {
            Some(id) => WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, id).await?,
            None => Vec::new(),
        };
        let mut executions = ExecutionRepo::list_by_task(&*self.db, &task.id, page.clone())
            .await?
            .items;
        let mut artifacts = CollaborationRepo::list_artifacts(&*self.db, &task.id, page.clone())
            .await?
            .items;
        let mut messages = CollaborationRepo::list_messages(&*self.db, &task.id, page.clone())
            .await?
            .items;
        let mut handoffs = CollaborationRepo::list_handoffs(&*self.db, &task.id, page.clone())
            .await?
            .items;
        let mut proposals = CollaborationRepo::list_proposals(&*self.db, &task.id, page.clone())
            .await?
            .items;
        let mut decisions = CollaborationRepo::list_decisions(&*self.db, &task.id, page)
            .await?
            .items;
        if let Some(work_unit_id) = wake.work_unit_id.as_deref() {
            executions.retain(|execution| {
                work_unit_context_matches(Some(work_unit_id), execution.work_unit_id.as_deref())
            });
            messages.retain(|message| {
                work_unit_context_matches(Some(work_unit_id), message.work_unit_id.as_deref())
            });
            handoffs.retain(|handoff| {
                work_unit_context_matches(Some(work_unit_id), handoff.work_unit_id.as_deref())
            });
            proposals.retain(|proposal| {
                work_unit_proposal_matches(
                    Some(work_unit_id),
                    proposal.target.kind,
                    &proposal.target.id,
                )
            });
            let proposal_ids = proposals
                .iter()
                .map(|proposal| proposal.id.as_str())
                .collect::<HashSet<_>>();
            decisions.retain(|decision| proposal_ids.contains(decision.proposal_id.as_str()));
            let mut linked_artifact_ids = HashSet::new();
            for message in &messages {
                linked_artifact_ids.extend(message.artifact_ids.iter().map(String::as_str));
            }
            for handoff in &handoffs {
                linked_artifact_ids.extend(handoff.artifact_ids.iter().map(String::as_str));
            }
            for proposal in &proposals {
                linked_artifact_ids.extend(proposal.artifact_ids.iter().map(String::as_str));
            }
            let execution_ids = executions
                .iter()
                .map(|execution| execution.id.as_str())
                .collect::<HashSet<_>>();
            artifacts.retain(|artifact| {
                let produced_by_visible_execution = match &artifact.producer {
                    db::ArtifactProducer::Execution { execution_id, .. } => {
                        execution_ids.contains(execution_id.as_str())
                    }
                    db::ArtifactProducer::ValidationRun { .. } => false,
                };
                linked_artifact_ids.contains(artifact.id.as_str()) || produced_by_visible_execution
            });
        }
        let event_payload = parse_payload(&event);
        let coordination = TaskCoordinationRepo::get_task_coordination(&*self.db, &task.id).await?;
        let repository = if let Some(id) = task.repo_id.as_deref() {
            db::RepoRepo::get_by_id(&*self.db, id).await?
        } else {
            None
        };
        let recovery_rows=sqlx::query("SELECT id,source_work_unit_id,recovery_work_unit_id,request_id,state FROM work_unit_integration_recovery WHERE task_id=? AND state NOT IN ('resolved','superseded') ORDER BY created_at,id LIMIT 16")
            .bind(&task.id).fetch_all(self.db.pool()).await?;
        let integration_recoveries=recovery_rows.into_iter().map(|row|Ok::<_,ServiceError>(json!({"id":row.try_get::<String,_>("id")?,"source_work_unit_id":row.try_get::<String,_>("source_work_unit_id")?,"recovery_work_unit_id":row.try_get::<Option<String>,_>("recovery_work_unit_id")?,"request_id":row.try_get::<Option<String>,_>("request_id")?,"state":row.try_get::<String,_>("state")?}))).collect::<Result<Vec<_>>>()?;
        let report_repair =
            crate::review_report_repair::context(&self.db, &task.id, &event.id).await?;
        Ok(json!({
            "review_report_repair": report_repair,
            "integration_recoveries":integration_recoveries,
            // Agent-facing context names repository identity, never the
            // Project source local_path. A worker must operate only in its
            // exact WorkUnit Workspace paths.
            "repository": repository.as_ref().map(|repo| json!({"id":repo.id,"name":repo.name,"default_branch":repo.default_branch})),
            "coordination_authorization_version": coordination.as_ref().map(|c|c.authorization_version),
            "task": {
                "id": task.id,
                "project_id": task.project_id,
                "title": truncate(&task.title, 512),
                "description": task.description.as_deref().map(|value| truncate(value, 16 * 1024)),
                "lifecycle_state": task.lifecycle_state,
                "version": task.version,
            },
            "task_role": {
                "id": role.id,
                "role": role.role,
                "coordination_mode": role.coordination_mode.map(|mode| mode.to_string()),
                "policy_ref": POLICY_REF,
                "policy_version": POLICY_VERSION,
                "policy_digest": wake.policy_digest,
                "version": wake.task_role_version,
                "policy_json": wake.task_role_policy_json,
                "policy_digest_for_task_role": task_role_policy_digest(&wake.task_role_policy_json),
                "pr6_policy": role_policy.context_value(),
            },
            "active_memberships": memberships.iter()
                .filter(|membership| membership.status == RoleMembershipStatus::Active)
                .map(|membership| json!({"actor_kind": membership.actor_kind.to_string(), "actor_id": membership.actor_id}))
                .collect::<Vec<_>>(),
            "work_units": unit_context,
            "workspace_state": {
                "task_integration": task_integration_workspace.map(|workspace| json!({
                    "workspace_id": workspace.id,
                    "status": format!("{:?}", workspace.status),
                    "branch": workspace.branch,
                    "before_sha": workspace.before_sha,
                    "worktree_path": workspace.worktree_path,
                })),
                "work_unit": work_unit_workspaces.iter().find(|workspace| {
                    task.repo_id.as_deref() == Some(workspace.repo_id.as_str())
                }).or_else(|| (work_unit_workspaces.len() == 1).then(|| &work_unit_workspaces[0])).map(|workspace| json!({
                    "workspace_id": workspace.id,
                    "status": format!("{:?}", workspace.status),
                    "branch": workspace.branch,
                    "before_sha": workspace.before_sha,
                    "worktree_path": workspace.worktree_path,
                })),
                "work_unit_repositories": work_unit_workspaces.iter().map(|workspace| json!({
                    "repo_id": workspace.repo_id,
                    "workspace_id": workspace.id,
                    "status": format!("{:?}", workspace.status),
                    "branch": workspace.branch,
                    "before_sha": workspace.before_sha,
                    "worktree_path": workspace.worktree_path,
                })).collect::<Vec<_>>(),
            },
            "executions": executions.iter().map(|execution| json!({
                "id": execution.id,
                "actor_kind": execution.actor_kind.map(|kind| kind.to_string()),
                "actor_id": execution.actor_id,
                "role": execution.role,
                "status": execution.status.to_string(),
                "work_unit_id": execution.work_unit_id,
                "summary": execution.summary.as_deref().map(|value| truncate(value, 4096)),
                "error": execution.error.as_deref().map(|value| truncate(value, 4096)),
            })).collect::<Vec<_>>(),
            "artifacts": artifacts.iter().map(|artifact| json!({
                "id": artifact.id,
                "kind": artifact.kind.to_string(),
                "digest": artifact.digest,
                "metadata": truncate(&artifact.metadata_json, 4096),
                "content": artifact.content.as_deref().map(|content| truncate(content, 4096)),
                "producer": artifact.producer,
            })).collect::<Vec<_>>(),
            "messages": messages.iter().map(|message| json!({
                "id": message.id,
                "sender": message.sender,
                "target": message.target,
                "work_unit_id": message.work_unit_id,
                "body": truncate(&message.body, 4096),
                "artifact_ids": message.artifact_ids,
            })).collect::<Vec<_>>(),
            "handoffs": handoffs.iter().map(|handoff| json!({
                "id": handoff.id,
                "target": handoff.target,
                "work_unit_id": handoff.work_unit_id,
                "intent": handoff.intent.to_string(),
                "status": handoff.status.to_string(),
                "artifact_ids": handoff.artifact_ids,
            })).collect::<Vec<_>>(),
            "proposals": proposals.iter().map(|proposal| json!({
                "id": proposal.id,
                "target": proposal.target,
                "action": truncate(&proposal.action, 1024),
                "reason": truncate(&proposal.reason, 2048),
                "target_version": proposal.target_version,
                "target_digest": proposal.target_digest,
                "required_policy_ref": proposal.required_policy_ref,
                "required_policy_version": proposal.required_policy_version,
                "required_policy_digest": proposal.required_policy_digest,
                "status": proposal.status.to_string(),
            })).collect::<Vec<_>>(),
            "decisions": decisions.iter().map(|decision| json!({
                "id": decision.id,
                "proposal_id": decision.proposal_id,
                "proposal_version": decision.proposal_version,
                "outcome": decision.outcome.to_string(),
                "rationale": truncate(&decision.rationale, 2048),
                "policy_ref": decision.policy_ref,
                "policy_version": decision.policy_version,
                "policy_digest": decision.policy_digest,
            })).collect::<Vec<_>>(),
            "wake": {
                "id": wake.id,
                "event_id": event.id,
                "event_sequence": event.sequence,
                "event_type": event.event_type,
                "event_entity_type": event.entity_type,
                "event_entity_id": event.entity_id,
                "scope_type": event.scope_type,
                "scope_id": event.scope_id,
                "correlation_id": event.correlation_id,
                "causation_id": event.causation_id,
                "causation_depth": event.causation_depth,
                "payload": event_payload,
                "work_unit_id": wake.work_unit_id,
            }
        }))
    }

    async fn build_review_findings_context(
        &self,
        wake: &OrchestratorWake,
        role: &TaskRole,
        memberships: &[RoleMembership],
        role_policy: &TaskRoleOrchestratorPolicy,
        request: &db::TaskCoordinationRequest,
    ) -> Result<Value> {
        if wake.work_unit_id.is_some()
            || request.task_id != wake.task_id
            || request.wake_id.as_deref().is_some_and(|id| id != wake.id)
        {
            return Err(ServiceError::invalid_operation(
                "ReviewFindings requires its exact workspace-free coordinator request",
            ));
        }
        let task = TaskRepo::get_by_id(&*self.db, &wake.task_id, false)
            .await?
            .ok_or_else(|| ServiceError::not_found("task", wake.task_id.clone()))?;
        let coordination = TaskCoordinationRepo::get_task_coordination(&*self.db, &task.id)
            .await?
            .ok_or_else(|| ServiceError::not_found("task coordination", task.id.clone()))?;
        if coordination.authorization_version != request.authorization_version
            || coordination.revoked_at.is_some()
            || coordination.team_stale
        {
            return Err(ServiceError::invalid_operation(
                "ReviewFindings authorization changed before context load",
            ));
        }
        let coordination_service = crate::task_coordination::TaskCoordinationService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.event_bus),
        );
        let (context_key, review_findings) = match request.kind {
            db::TaskCoordinationRequestKind::ReviewFindings => {
                let mut exact = crate::task_rework::TaskReworkService::new(
                    Arc::clone(&self.db),
                    Arc::clone(&self.event_bus),
                )
                .exact_review_findings_context(request)
                .await?;
                let result = exact["reviewed_result"].clone();
                let text = |key: &str| result[key].as_str().map(str::to_owned);
                if let (Some(workspace_id), Some(commit), Some(snapshot)) = (
                    text("workspace_id"),
                    text("commit_sha"),
                    text("workspace_snapshot_digest"),
                ) {
                    let related = crate::task_coordination::related_validation_context(
                        &self.db,
                        &request.task_id,
                        &workspace_id,
                        &commit,
                        &snapshot,
                    )
                    .await?;
                    exact["related_validation_runs"] = related;
                }
                ("review_findings", exact)
            }
            db::TaskCoordinationRequestKind::ValidationFindings => (
                "validation_findings",
                coordination_service
                    .exact_validation_findings_context(request)
                    .await?,
            ),
            db::TaskCoordinationRequestKind::HumanDecisionResume => (
                "human_decision_resume",
                coordination_service
                    .exact_human_decision_resume_context(request)
                    .await?,
            ),
            db::TaskCoordinationRequestKind::ExternalFeedback => (
                "external_feedback",
                coordination_service
                    .exact_external_feedback_context(request)
                    .await?,
            ),
            _ => {
                return Err(ServiceError::invalid_operation(
                    "unsupported typed coordination request kind",
                ))
            }
        };
        let source_event = DomainEventRepo::get_event(&*self.db, &wake.event_id).await?;
        let source_event = source_event
            .ok_or_else(|| ServiceError::not_found("domain_event", wake.event_id.clone()))?;
        if source_event.entity_type != "task_coordination_request"
            || source_event.entity_id != request.id
            || source_event.event_type != "task.coordination_requested"
        {
            return Err(ServiceError::invalid_operation(
                "ReviewFindings wake is not attached to its exact durable request event",
            ));
        }
        let mut context = json!({
            "task": {
                "id": task.id,
                "project_id": task.project_id,
                "title": truncate(&task.title, 512),
                "description": task.description.as_deref().map(|value| truncate(value, 16 * 1024)),
                "lifecycle_state": task.lifecycle_state,
                "version": task.version,
            },
            "coordination_authorization_version": coordination.authorization_version,
            "task_role": {
                "id": role.id,
                "role": role.role,
                "policy_ref": POLICY_REF,
                "policy_version": POLICY_VERSION,
                "policy_digest": wake.policy_digest,
                "version": wake.task_role_version,
                "policy_json": wake.task_role_policy_json,
                "policy_digest_for_task_role": task_role_policy_digest(&wake.task_role_policy_json),
                "pr6_policy": role_policy.context_value(),
            },
            "active_memberships": memberships.iter()
                .filter(|membership| membership.status == RoleMembershipStatus::Active)
                .map(|membership| json!({"actor_kind": membership.actor_kind.to_string(), "actor_id": membership.actor_id}))
                .collect::<Vec<_>>(),
            "wake": {
                "id": wake.id,
                "event_id": source_event.id,
                "event_sequence": source_event.sequence,
                "event_type": source_event.event_type,
                "event_entity_type": source_event.entity_type,
                "event_entity_id": source_event.entity_id,
                "scope_type": source_event.scope_type,
                "scope_id": source_event.scope_id,
                "correlation_id": source_event.correlation_id,
                "causation_id": source_event.causation_id,
                "causation_depth": source_event.causation_depth,
                "payload": parse_payload(&source_event),
            }
        });
        context[context_key] = review_findings;
        Ok(context)
    }

    async fn reconcile_orchestrator_terminal(&self, event: &DomainEvent) -> Result<bool> {
        if event.entity_type != "execution"
            || event.scope_type != "task"
            || !matches!(
                event.event_type.as_str(),
                "execution.completed"
                    | "execution.failed"
                    | "execution.stalled"
                    | "execution.cancelled"
            )
        {
            return Ok(false);
        }
        let Some(execution) = ExecutionRepo::get_by_id(&*self.db, &event.entity_id).await? else {
            return Ok(false);
        };
        let coordination_request =
            TaskCoordinationRepo::get_task_coordination_request_by_execution(
                &*self.db,
                &execution.id,
            )
            .await?;
        if execution.task_id != event.scope_id
            || !crate::role_capabilities::execution_has_capability(
                &self.db,
                &execution.id,
                api_types::TaskRoleCapability::Orchestration,
            )
            .await?
        {
            return Ok(false);
        }
        let event_status_matches =
            terminal_event_matches_execution(&event.event_type, &execution.status);
        if !event_status_matches {
            // This event belongs to an orchestrate Execution, so it must not
            // fall through to generic wake classification. Its payload is
            // only a signal; the current durable Execution status is authority.
            return Ok(true);
        }
        let Some((wake, attempt)) =
            OrchestratorWakeRepo::get_orchestrator_wake_by_execution(&*self.db, &execution.id)
                .await?
        else {
            return Ok(true);
        };
        // A crash after updating the wake but before completing the source
        // event receipt must not reset the retry delay or reverse a terminal
        // result when the event is replayed.
        if wake.state == OrchestratorWakeState::Pending && wake.current_attempt.is_none()
            || matches!(
                wake.state,
                OrchestratorWakeState::Completed | OrchestratorWakeState::Failed
            )
        {
            return Ok(true);
        }
        if wake.current_attempt != Some(attempt.attempt_number) {
            return Ok(true);
        }
        if !wake_uses_current_policy(&wake) {
            let now = now_rfc3339();
            OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                &*self.db,
                db::TransitionOrchestratorWakeExecution {
                    wake_id: wake.id.clone(),
                    attempt_number: attempt.attempt_number,
                    execution_id: execution.id.clone(),
                    lease_owner: None,
                    expected_state: Some(attempt.state.clone()),
                    state: "failed".to_owned(),
                    last_error: Some(Some(
                        "durable wake policy reference or digest is unsupported".to_owned(),
                    )),
                    updated_at: now.clone(),
                },
            )
            .await?;
            OrchestratorWakeRepo::transition_orchestrator_wake(
                &*self.db,
                db::TransitionOrchestratorWake {
                    id: wake.id.clone(),
                    expected_state: Some(wake.state),
                    lease_owner: None,
                    state: OrchestratorWakeState::Failed,
                    available_at: None,
                    current_attempt: None,
                    last_error: Some(Some(
                        "durable wake policy reference or digest is unsupported".to_owned(),
                    )),
                    updated_at: now,
                },
            )
            .await?;
            return Ok(true);
        }
        let Some(expected_running_state) = terminal_reconciliation_state(&wake, &attempt) else {
            return Ok(true);
        };
        let now = now_rfc3339();
        let availability_wake_at =
            if event.event_type == "execution.failed" && wake.causation_depth < 16 {
                executor_availability_wake_at(&execution, &now)
            } else {
                None
            };
        if event.event_type == "execution.completed" {
            let mut allowed_outputs: Option<Vec<CoordinatorOutputKind>> = None;
            if let Some(request) = coordination_request
                .as_ref()
                .filter(|request| is_typed_triage_kind(request.kind))
            {
                let dispatch =
                    TaskLifecycleRepo::get_task_dispatch(&*self.db, &request.task_id).await?;
                let batch_state =
                    TaskCoordinationRepo::project_plan_batch_coordination_request_state(
                        &*self.db,
                        &request.id,
                    )
                    .await?;
                if dispatch.is_some_and(|dispatch| dispatch.state == db::TaskDispatchState::Paused)
                    || batch_state.as_deref() == Some("paused")
                {
                    // Preserve the completed provider response and its exact
                    // request. The durable completion scanner retries triage
                    // after the same authorization is resumed.
                    tracing::info!(
                        task_id = %request.task_id,
                        request_id = %request.id,
                        execution_id = %execution.id,
                        "completed ReviewFindings response deferred while dispatch is paused"
                    );
                    return Ok(true);
                }

                let snapshot_policy =
                    TaskRoleOrchestratorPolicy::parse(&wake.task_role_policy_json)
                        .map_err(invalid_action)?;
                if snapshot_policy.action_limit() < 1
                    || snapshot_policy
                        .allowed_actions
                        .as_ref()
                        .is_some_and(|allowed| {
                            !allowed.contains(&OrchestratorActionKind::ReviewFindings)
                        })
                {
                    return Err(invalid_action(
                        "admitted TaskRole policy excludes ReviewFindings",
                    ));
                }
                let current_policy = self.validate_current_role_policy(&wake).await?;
                if current_policy
                    .allowed_actions
                    .as_ref()
                    .is_some_and(|allowed| {
                        !allowed.contains(&OrchestratorActionKind::ReviewFindings)
                    })
                {
                    return Err(invalid_action(
                        "Current TaskRole policy excludes ReviewFindings",
                    ));
                }
                // New output kinds need explicit permission in both the
                // admitting snapshot and the current policy.
                let snapshot_kinds = coordinator_output_kinds(&snapshot_policy);
                let current_kinds = coordinator_output_kinds(&current_policy);
                allowed_outputs = match (snapshot_kinds, current_kinds) {
                    (Some(snapshot), Some(current)) => Some(
                        snapshot
                            .into_iter()
                            .filter(|kind| current.contains(kind))
                            .collect(),
                    ),
                    _ => None,
                };
            }
            let completed = if let Some(request) = coordination_request.as_ref() {
                crate::task_coordination::TaskCoordinationService::new(
                    Arc::clone(&self.db),
                    Arc::clone(&self.event_bus),
                )
                .with_work_unit_service(Arc::new(
                    self.task_service.orchestrator_work_unit_service(),
                ))
                .complete_turn_with_outputs(request, &execution, allowed_outputs.as_deref())
                .await
            } else {
                self.apply_completed_actions(&execution, &wake).await
            };
            if let Err(error) = completed {
                let error = normalize_correction_batch_rejection(error);
                match error {
                    ServiceError::Coordination {
                        code: "coordination.paused",
                        ..
                    } => {
                        if let Some(request) = coordination_request.as_ref() {
                            tracing::info!(
                                task_id = %request.task_id,
                                request_id = %request.id,
                                execution_id = %execution.id,
                                "completed ReviewFindings response deferred by the writer pause fence"
                            );
                        }
                        return Ok(true);
                    }
                    ServiceError::InvalidOperation { .. }
                    | ServiceError::AuthorizationDenied { .. }
                    | ServiceError::NotFound { .. }
                    | ServiceError::Conflict(_)
                    | ServiceError::Coordination { .. }
                    | ServiceError::Db(db::DbError::StaleOrchestratorAction) => {
                        if let Some(request) = coordination_request.as_ref() {
                            crate::task_coordination::TaskCoordinationService::new(
                                Arc::clone(&self.db),
                                Arc::clone(&self.event_bus),
                            )
                            .mark_request_failed(
                                request,
                                match &error {
                                    ServiceError::Coordination { code, .. } => code,
                                    _ => "coordination.plan_invalid",
                                },
                                &error.to_string(),
                            )
                            .await?;
                        }
                        OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                            &*self.db,
                            db::TransitionOrchestratorWakeExecution {
                                wake_id: wake.id.clone(),
                                attempt_number: attempt.attempt_number,
                                execution_id: execution.id.clone(),
                                lease_owner: None,
                                expected_state: Some(attempt.state.clone()),
                                state: "failed".to_owned(),
                                last_error: Some(Some(error.to_string())),
                                updated_at: now.clone(),
                            },
                        )
                        .await?;
                        OrchestratorWakeRepo::transition_orchestrator_wake(
                            &*self.db,
                            db::TransitionOrchestratorWake {
                                id: wake.id,
                                expected_state: Some(expected_running_state),
                                lease_owner: None,
                                state: OrchestratorWakeState::Failed,
                                available_at: None,
                                current_attempt: None,
                                last_error: Some(Some(error.to_string())),
                                updated_at: now,
                            },
                        )
                        .await?;
                        return Ok(true);
                    }
                    transient => return Err(transient),
                }
            }
            OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                &*self.db,
                db::TransitionOrchestratorWakeExecution {
                    wake_id: wake.id.clone(),
                    attempt_number: attempt.attempt_number,
                    execution_id: execution.id,
                    lease_owner: None,
                    expected_state: Some(attempt.state.clone()),
                    state: "completed".to_owned(),
                    last_error: None,
                    updated_at: now.clone(),
                },
            )
            .await?;
            OrchestratorWakeRepo::transition_orchestrator_wake(
                &*self.db,
                db::TransitionOrchestratorWake {
                    id: wake.id,
                    expected_state: Some(expected_running_state),
                    lease_owner: None,
                    state: OrchestratorWakeState::Completed,
                    available_at: None,
                    current_attempt: None,
                    last_error: None,
                    updated_at: now,
                },
            )
            .await?;
        } else if let Some(available_at) = availability_wake_at {
            // Typed executor unavailability is not a cognitive failure. Park
            // this exact leased/running wake until the provider's persisted
            // deadline instead of consuming the ordinary failure retry path
            // or failing at MAX_AUTOMATIC_ATTEMPTS. attempt_count is retained:
            // every due renewal is a normal admission charged against the
            // existing historical count. No Execution starts while parked.
            let reason = "orchestrator Execution is waiting for executor availability";
            OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                &*self.db,
                db::TransitionOrchestratorWakeExecution {
                    wake_id: wake.id.clone(),
                    attempt_number: attempt.attempt_number,
                    execution_id: execution.id.clone(),
                    lease_owner: None,
                    expected_state: Some(attempt.state.clone()),
                    state: "failed".to_owned(),
                    last_error: Some(Some(reason.to_owned())),
                    updated_at: now.clone(),
                },
            )
            .await?;
            OrchestratorWakeRepo::transition_orchestrator_wake(
                &*self.db,
                db::TransitionOrchestratorWake {
                    id: wake.id,
                    expected_state: Some(expected_running_state),
                    lease_owner: None,
                    state: OrchestratorWakeState::Pending,
                    available_at: Some(available_at),
                    current_attempt: Some(None),
                    last_error: Some(Some(reason.to_owned())),
                    updated_at: now,
                },
            )
            .await?;
        } else if event.event_type != "execution.cancelled"
            && wake.attempt_count < MAX_AUTOMATIC_ATTEMPTS
            && wake.causation_depth < 16
        {
            let reason = if event.event_type == "execution.stalled" {
                "orchestrator Execution stalled"
            } else {
                "orchestrator Execution failed"
            };
            OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                &*self.db,
                db::TransitionOrchestratorWakeExecution {
                    wake_id: wake.id.clone(),
                    attempt_number: attempt.attempt_number,
                    execution_id: execution.id,
                    lease_owner: None,
                    expected_state: Some(attempt.state.clone()),
                    state: "failed".to_owned(),
                    last_error: Some(Some(reason.to_owned())),
                    updated_at: now.clone(),
                },
            )
            .await?;
            OrchestratorWakeRepo::transition_orchestrator_wake(
                &*self.db,
                db::TransitionOrchestratorWake {
                    id: wake.id,
                    expected_state: Some(expected_running_state),
                    lease_owner: None,
                    state: OrchestratorWakeState::Pending,
                    available_at: Some(add_duration(&now, RETRY_DELAY)),
                    current_attempt: Some(None),
                    last_error: Some(Some(reason.to_owned())),
                    updated_at: now,
                },
            )
            .await?;
        } else {
            if let Some(request) = coordination_request.as_ref() {
                let coordination = crate::task_coordination::TaskCoordinationService::new(
                    Arc::clone(&self.db),
                    Arc::clone(&self.event_bus),
                );
                if event.event_type == "execution.cancelled" {
                    coordination.mark_request_cancelled(request).await.ok();
                } else {
                    coordination
                        .mark_request_failed(
                            request,
                            "coordination.turn_failed",
                            "the coordination turn failed after its retry limit",
                        )
                        .await
                        .ok();
                }
            }
            let reason = match event.event_type.as_str() {
                "execution.cancelled" => {
                    "orchestrator Execution was cancelled; a new explicit collaboration wake is required"
                }
                "execution.stalled" => {
                    "orchestrator Execution stalled and retry limit was reached"
                }
                _ => "orchestrator Execution failed and retry limit was reached",
            };
            OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                &*self.db,
                db::TransitionOrchestratorWakeExecution {
                    wake_id: wake.id.clone(),
                    attempt_number: attempt.attempt_number,
                    execution_id: execution.id.clone(),
                    lease_owner: None,
                    expected_state: Some(attempt.state.clone()),
                    state: "failed".to_owned(),
                    last_error: Some(Some(reason.to_owned())),
                    updated_at: now.clone(),
                },
            )
            .await?;
            OrchestratorWakeRepo::transition_orchestrator_wake(
                &*self.db,
                db::TransitionOrchestratorWake {
                    id: wake.id,
                    expected_state: Some(expected_running_state),
                    lease_owner: None,
                    state: OrchestratorWakeState::Failed,
                    available_at: None,
                    current_attempt: Some(None),
                    last_error: Some(Some(reason.to_owned())),
                    updated_at: now,
                },
            )
            .await?;
        }
        Ok(true)
    }

    /// An approved Task coordination plan is materialized only by the
    /// deterministic plan path. Until its exact receipt exists, a generic
    /// event-driven orchestrator turn must not create parallel WorkUnits
    /// outside the plan's repository pins and workspace preparation.
    async fn has_approved_unmaterialized_coordination_plan(&self, task_id: &str) -> Result<bool> {
        let has_plan: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM task_coordination_plan AS plan
                WHERE plan.task_id = ?
                  AND plan.state = 'approved'
                  AND NOT EXISTS (
                      SELECT 1 FROM task_coordination_materialization AS receipt
                      WHERE receipt.plan_artifact_id = plan.artifact_id
                  )
            )",
        )
        .bind(task_id)
        .fetch_one(self.db.pool())
        .await?;
        Ok(has_plan)
    }

    async fn apply_completed_actions(
        &self,
        execution: &db::Execution,
        wake: &OrchestratorWake,
    ) -> Result<()> {
        if !wake_uses_current_policy(wake) {
            return Err(invalid_action(
                "completed orchestrator wake has an unsupported policy reference or digest",
            ));
        }
        let response_text = execution.summary.as_deref().ok_or_else(|| {
            invalid_action("completed orchestrator Execution has no action response")
        })?;
        if response_text.len() > MAX_ACTION_RESPONSE_BYTES {
            return Err(invalid_action(
                "orchestrator response exceeds the 64 KiB action limit",
            ));
        }
        let response =
            serde_json::from_str::<OrchestratorResponse>(response_text).map_err(|_| {
                invalid_action("orchestrator response is not the required JSON action envelope")
            })?;
        // Validate this immutable output against the policy snapshot that
        // admitted the wake. Completed receipts are historical facts; replay
        // recognizes them before consulting current TaskRole authority.
        let snapshot_policy = TaskRoleOrchestratorPolicy::parse(&wake.task_role_policy_json)
            .map_err(invalid_action)?;
        validate_action_policy(&snapshot_policy, &response.actions)?;
        if response.actions.len() > snapshot_policy.action_limit() {
            return Err(invalid_action(
                "orchestrator actions exceed the admitted TaskRole policy",
            ));
        }
        let collaboration =
            CollaborationService::new(Arc::clone(&self.db), Arc::clone(&self.event_bus));
        let work_units = self.task_service.orchestrator_work_unit_service();
        if crate::review_report_repair::context(&self.db, &wake.task_id, &wake.event_id)
            .await?
            .is_some()
            && response
                .actions
                .iter()
                .any(|action| matches!(action, OrchestratorAction::CreateWorkUnit { .. }))
        {
            return Err(invalid_action("An invalid-report recovery must repair its exact review; it cannot create replacement WorkUnits"));
        }
        if response
            .actions
            .iter()
            .any(|action| matches!(action, OrchestratorAction::CreateWorkUnit { .. }))
            && self
                .has_approved_unmaterialized_coordination_plan(&wake.task_id)
                .await?
        {
            return Err(ServiceError::Coordination {
                code: "coordination.plan_pending_materialization",
                message: "an approved Task coordination plan is not materialized yet; only plan materialization may create its WorkUnits".to_owned(),
            });
        }
        for (index, action) in response.actions.into_iter().enumerate() {
            let action_json = serde_json::to_vec(&action)
                .map_err(|_| invalid_action("orchestrator action cannot be serialized"))?;
            let action_digest = hex::encode(sha2::Sha256::digest(&action_json));
            let action_type = action.action_type();
            if matches!(
                action,
                OrchestratorAction::RequestValidation(_)
                    | OrchestratorAction::AskHuman(_)
                    | OrchestratorAction::ProposeReplan(_)
            ) {
                return Err(crate::task_coordination::output_not_permitted(
                    "typed coordination outputs require a typed request turn; the event-driven action channel has no request to anchor them",
                ));
            }
            if self
                .completed_action_receipt_matches(
                    &execution.id,
                    index as i64,
                    action_type,
                    &action_digest,
                )
                .await?
            {
                continue;
            }
            if matches!(action, OrchestratorAction::CreateWorkUnit { .. }) {
                Box::pin(self.ensure_generic_work_creation_has_no_review_owner(wake)).await?;
            }
            let current_policy = match self.validate_current_role_policy(wake).await {
                Ok(policy) => policy,
                Err(error) => {
                    if self
                        .completed_action_receipt_matches(
                            &execution.id,
                            index as i64,
                            action_type,
                            &action_digest,
                        )
                        .await?
                    {
                        continue;
                    }
                    return Err(error);
                }
            };
            if !current_policy.permits(&action) {
                return Err(invalid_action(
                    "TaskRole policy no longer permits this orchestrator action",
                ));
            }
            let now = now_rfc3339();
            let record = OrchestratorWakeRepo::reserve_orchestrator_action(
                &*self.db,
                db::ReserveOrchestratorAction {
                    execution_id: execution.id.clone(),
                    action_index: index as i64,
                    action_type: action_type.to_owned(),
                    action_digest: action_digest.clone(),
                    result_id: new_uuid_v4(),
                    now: now.clone(),
                },
            )
            .await?;
            if record.state == "completed" {
                continue;
            }
            let current_policy = match self.validate_current_role_policy(wake).await {
                Ok(policy) => policy,
                Err(error) => {
                    if self
                        .completed_action_receipt_matches(
                            &execution.id,
                            index as i64,
                            action_type,
                            &action_digest,
                        )
                        .await?
                    {
                        continue;
                    }
                    return Err(error);
                }
            };
            if !current_policy.permits(&action) {
                return Err(invalid_action(
                    "TaskRole policy changed before the orchestrator action was applied",
                ));
            }
            let source = CollaborationActorSource::Execution(execution.id.clone());
            match action {
                OrchestratorAction::RequestValidation(_)
                | OrchestratorAction::AskHuman(_)
                | OrchestratorAction::ProposeReplan(_) => {
                    return Err(crate::task_coordination::output_not_permitted(
                        "typed outputs require a typed coordination request turn",
                    ));
                }
                OrchestratorAction::RepairReviewReport {
                    source_execution_id,
                } => {
                    crate::review_report_repair::authorize(
                        &self.db,
                        &source_execution_id,
                        &execution.id,
                    )
                    .await?;
                }
                OrchestratorAction::Message {
                    target,
                    work_unit_id,
                    body,
                } => {
                    if !action_work_unit_matches(
                        wake.work_unit_id.as_deref(),
                        work_unit_id.as_deref(),
                    ) {
                        return Err(invalid_action(
                            "Message WorkUnit must remain inside the exact wake scope",
                        ));
                    }
                    if body.trim().is_empty()
                        || body.len() > 8192
                        || work_unit_id
                            .as_ref()
                            .is_some_and(|id| id.trim().is_empty() || id.len() > 128)
                    {
                        return Err(invalid_action("Message body must contain 1 to 8192 bytes"));
                    }
                    collaboration
                        .create_message_with_id(
                            source,
                            CreateMessageInput {
                                task_id: wake.task_id.clone(),
                                target: target.into_domain()?,
                                work_unit_id,
                                body,
                                artifact_ids: Vec::new(),
                            },
                            record.result_id.clone(),
                        )
                        .await?;
                }
                OrchestratorAction::Handoff {
                    target,
                    work_unit_id,
                    intent,
                } => {
                    if !action_work_unit_matches(
                        wake.work_unit_id.as_deref(),
                        work_unit_id.as_deref(),
                    ) {
                        return Err(invalid_action(
                            "Handoff WorkUnit must remain inside the exact wake scope",
                        ));
                    }
                    if work_unit_id
                        .as_ref()
                        .is_some_and(|id| id.trim().is_empty() || id.len() > 128)
                    {
                        return Err(invalid_action("Handoff WorkUnit id must be bounded"));
                    }
                    collaboration
                        .create_handoff_with_id(
                            source,
                            CreateHandoffInput {
                                task_id: wake.task_id.clone(),
                                source_role_id: None,
                                target: target.into_domain()?,
                                work_unit_id,
                                intent,
                                parent_execution_id: Some(execution.id.clone()),
                                expected_policy_ref: Some(wake.policy_ref.clone()),
                                artifact_ids: Vec::new(),
                            },
                            record.result_id.clone(),
                        )
                        .await?;
                }
                OrchestratorAction::CreateWorkUnit {
                    title,
                    scope,
                    role,
                    parent_work_unit_id,
                    assigned_actor,
                    requires_integration,
                    review_subject,
                } => {
                    if title.trim().is_empty()
                        || title.len() > 512
                        || scope.trim().is_empty()
                        || scope.len() > 4096
                        || role.trim().is_empty()
                        || role.len() > 128
                        || review_subject.as_ref().is_some_and(|subject| {
                            subject.reviewed_work_unit_id.trim().is_empty()
                                || subject.reviewed_work_unit_id.len() > 128
                        })
                        || parent_work_unit_id
                            .as_ref()
                            .is_some_and(|id| id.trim().is_empty() || id.len() > 128)
                        || assigned_actor
                            .as_ref()
                            .is_some_and(|actor| actor.actor_id.len() > 128)
                        || wake
                            .work_unit_id
                            .as_deref()
                            .is_some_and(|id| parent_work_unit_id.as_deref() != Some(id))
                    {
                        return Err(invalid_action(
                            "WorkUnit creation requires bounded title, scope, role, parent, and Actor fields",
                        ));
                    }
                    Box::pin(self.ensure_generic_work_creation_has_no_review_owner(wake)).await?;
                    work_units
                        .create_with_id(
                            source,
                            crate::CreateWorkUnitInput {
                                task_id: wake.task_id.clone(),
                                title,
                                scope,
                                execution_instructions: None,
                                role,
                                parent_work_unit_id,
                                assigned_actor: assigned_actor
                                    .map(ActionActorRef::into_domain)
                                    .transpose()?,
                                requires_integration,
                                provenance: Some(db::WorkUnitProvenance::Actor(ActorRef::Agent(
                                    wake.actor_id.clone(),
                                ))),
                                review_subject: review_subject
                                    .map(|subject| subject.reviewed_work_unit_id),
                                artifact_inputs: Vec::new(),
                                review_approval: None,
                            },
                            record.result_id.clone(),
                        )
                        .await?;
                }
                OrchestratorAction::Proposal {
                    target,
                    action,
                    reason,
                    target_version,
                    target_digest,
                } => {
                    if wake.work_unit_id.as_deref().is_some_and(|id| {
                        target.kind != ProposalTargetKind::WorkUnit || target.id != id
                    }) || target.id.trim().is_empty()
                        || target.id.len() > 128
                        || action.len() > 128
                        || target_digest
                            .as_ref()
                            .is_some_and(|digest| digest.len() > 128)
                        || target_version.is_some_and(|version| version < 1)
                        || !is_protected_action(&action)
                        || reason.trim().is_empty()
                        || reason.len() > 8192
                        || (target_version.is_none() && target_digest.is_none())
                    {
                        return Err(invalid_action(
                            "Proposal must name a protected action, bounded rationale, and target version or digest",
                        ));
                    }
                    collaboration
                        .create_proposal_with_id(
                            source,
                            CreateProposalInput {
                                task_id: wake.task_id.clone(),
                                target,
                                action,
                                reason,
                                target_version,
                                target_digest,
                                required_policy_ref: Some(wake.policy_ref.clone()),
                                required_policy_version: Some(wake.policy_version),
                                required_policy_digest: Some(wake.policy_digest.clone()),
                                supersedes_proposal_id: None,
                                artifact_ids: Vec::new(),
                            },
                            record.result_id.clone(),
                        )
                        .await?;
                }
            }
            if !self
                .completed_action_receipt_matches(
                    &execution.id,
                    index as i64,
                    action_type,
                    &action_digest,
                )
                .await?
            {
                return Err(invalid_action(
                    "orchestrator effect did not atomically complete its action receipt",
                ));
            }
        }
        Ok(())
    }

    async fn completed_action_receipt_matches(
        &self,
        execution_id: &str,
        action_index: i64,
        action_type: &str,
        action_digest: &str,
    ) -> Result<bool> {
        let Some(record) =
            OrchestratorWakeRepo::get_orchestrator_action(&*self.db, execution_id, action_index)
                .await?
        else {
            return Ok(false);
        };
        if record.action_type != action_type || record.action_digest != action_digest {
            return Err(db::DbError::IdempotencyConflict.into());
        }
        Ok(record.state == "completed")
    }

    async fn validate_current_role_policy(
        &self,
        wake: &OrchestratorWake,
    ) -> Result<TaskRoleOrchestratorPolicy> {
        let Some(role) = TaskRoleRepo::get_by_id(&*self.db, &wake.task_role_id).await? else {
            return Err(invalid_action("orchestrator TaskRole no longer exists"));
        };
        if role.task_id != wake.task_id
            || role.coordination_mode != wake.coordination_mode
            || role.version != wake.task_role_version
            || role.policy_json != wake.task_role_policy_json
        {
            return Err(invalid_action(
                "TaskRole version, coordination, or policy changed after wake admission",
            ));
        }
        if !crate::role_capabilities::current_task_role_has_capability(
            &self.db,
            &role.id,
            api_types::TaskRoleCapability::Orchestration,
        )
        .await?
        {
            return Err(invalid_action("TaskRole lost orchestration capability"));
        }
        let memberships = RoleMembershipRepo::list_by_role(&*self.db, &role.id, false).await?;
        if !memberships.iter().any(|membership| {
            membership.status == RoleMembershipStatus::Active
                && membership.actor_kind == wake.actor_kind
                && membership.actor_id == wake.actor_id
        }) {
            return Err(invalid_action(
                "orchestrator Actor is no longer an active TaskRole member",
            ));
        }
        let policy =
            TaskRoleOrchestratorPolicy::parse(&role.policy_json).map_err(invalid_action)?;
        if wake.actor_kind == ActorKind::Agent && !policy.permits_automatic_orchestration() {
            return Err(invalid_action(
                "TaskRole policy disables automatic Agent orchestration",
            ));
        }
        Ok(policy)
    }

    async fn provider_start_receipt_evidence(
        &self,
        execution: &db::Execution,
    ) -> Result<ProviderStartReceiptEvidence> {
        let attempt_type = "execution.provider_start_attempted";
        let attempt = DomainEventRepo::get_event_by_dedupe(
            &*self.db,
            &format!("{attempt_type}:{}", execution.id),
        )
        .await?;
        let mut outcome = None;
        for (event_type, evidence) in [
            (
                "execution.provider_start_accepted",
                ProviderStartReceiptEvidence::Accepted,
            ),
            (
                "execution.provider_start_rejected",
                ProviderStartReceiptEvidence::Rejected,
            ),
            (
                "execution.provider_start_uncertain",
                ProviderStartReceiptEvidence::Uncertain,
            ),
        ] {
            if let Some(event) = DomainEventRepo::get_event_by_dedupe(
                &*self.db,
                &format!("{event_type}:{}", execution.id),
            )
            .await?
            {
                if outcome.is_some() || !provider_start_event_matches_execution(&event, execution) {
                    return Ok(if attempt.is_some() {
                        ProviderStartReceiptEvidence::IncoherentWithAttempt
                    } else {
                        ProviderStartReceiptEvidence::IncoherentWithoutAttempt
                    });
                }
                outcome = Some(evidence);
            }
        }
        let Some(attempt) = attempt else {
            return Ok(if outcome.is_some() {
                ProviderStartReceiptEvidence::IncoherentWithoutAttempt
            } else {
                ProviderStartReceiptEvidence::NoAttempt
            });
        };
        if !provider_start_event_matches_execution(&attempt, execution)
            || attempt.event_type != attempt_type
        {
            return Ok(ProviderStartReceiptEvidence::IncoherentWithAttempt);
        }
        Ok(outcome.unwrap_or(ProviderStartReceiptEvidence::AttemptedWithoutOutcome))
    }

    async fn resolve_start_disposition(
        &self,
        wake: &OrchestratorWake,
        attempt: &OrchestratorWakeExecution,
        state: &str,
        reason: Option<&str>,
    ) -> Result<bool> {
        OrchestratorWakeRepo::resolve_orchestrator_start(
            &*self.db,
            db::ResolveOrchestratorStart {
                wake_id: wake.id.clone(),
                attempt_number: attempt.attempt_number,
                execution_id: attempt.execution_id.clone(),
                lease_owner: self.lease_owner.clone(),
                state: state.to_owned(),
                last_error: reason.map(str::to_owned),
                updated_at: now_rfc3339(),
            },
        )
        .await
        .map_err(ServiceError::from)
    }

    async fn fail_start_execution_if_running(
        &self,
        execution: &db::Execution,
        reason: &str,
    ) -> Result<()> {
        if ExecutionRepo::get_by_id(&*self.db, &execution.id)
            .await?
            .is_some_and(|current| current.status == ExecutionStatus::Running)
        {
            self.task_service
                .fail_execution_before_dispatch(&execution.id, reason.to_owned())
                .await?;
        }
        Ok(())
    }

    /// Keep a ReviewFindings request bound to its exact provider attempt while
    /// paused. Completed responses remain eligible for terminal reconciliation;
    /// running executions are retried only when the durable receipt proves no
    /// external Start was attempted.
    async fn preserve_paused_review_findings_attempt(
        &self,
        wake: &OrchestratorWake,
        request: &db::TaskCoordinationRequest,
    ) -> Result<bool> {
        if !is_typed_triage_kind(request.kind)
            || request.state != TaskCoordinationRequestState::Running
            || request.wake_id.as_deref() != Some(wake.id.as_str())
        {
            return Ok(false);
        }
        let Some(execution_id) = request.execution_id.as_deref() else {
            return Ok(false);
        };
        let Some(execution) = ExecutionRepo::get_by_id(&*self.db, execution_id).await? else {
            return Ok(false);
        };
        if execution.task_id != request.task_id {
            return Ok(false);
        }
        let Some((execution_wake, attempt)) =
            OrchestratorWakeRepo::get_orchestrator_wake_by_execution(&*self.db, execution_id)
                .await?
        else {
            return Ok(false);
        };
        if execution_wake.id != wake.id
            || execution_wake.current_attempt != Some(attempt.attempt_number)
            || wake.current_attempt != Some(attempt.attempt_number)
        {
            return Ok(false);
        }
        let (next_wake_state, last_error) = match &execution.status {
            ExecutionStatus::Cancelled => (
                OrchestratorWakeState::Running,
                "cancelled ReviewFindings attempt retained for terminal reconciliation",
            ),
            ExecutionStatus::Completed => (
                OrchestratorWakeState::Running,
                "completed ReviewFindings response retained while dispatch is paused",
            ),
            ExecutionStatus::Running => {
                match self.provider_start_receipt_evidence(&execution).await? {
                    ProviderStartReceiptEvidence::NoAttempt => {
                        self.fail_start_execution_if_running(
                            &execution,
                            "Task or Project batch paused before Harness Start",
                        )
                        .await?;
                        let failed_attempt =
                            OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                                &*self.db,
                                db::TransitionOrchestratorWakeExecution {
                                    wake_id: wake.id.clone(),
                                    attempt_number: attempt.attempt_number,
                                    execution_id: execution.id.clone(),
                                    lease_owner: Some(self.lease_owner.clone()),
                                    expected_state: Some(attempt.state.clone()),
                                    state: "failed".to_owned(),
                                    last_error: Some(Some(
                                        "paused before Harness Start with no external attempt"
                                            .to_owned(),
                                    )),
                                    updated_at: now_rfc3339(),
                                },
                            )
                            .await?;
                        if failed_attempt {
                            self.defer_wake_after_no_attempt(
                                wake,
                                "Task or Project batch paused before Harness Start",
                            )
                            .await?;
                            return Ok(true);
                        }
                        (
                            OrchestratorWakeState::Uncertain,
                            "paused no-Start attempt changed before durable reconciliation",
                        )
                    }
                    ProviderStartReceiptEvidence::Accepted => (
                        OrchestratorWakeState::Running,
                        "accepted ReviewFindings attempt retained while dispatch is paused",
                    ),
                    ProviderStartReceiptEvidence::Rejected
                    | ProviderStartReceiptEvidence::Uncertain
                    | ProviderStartReceiptEvidence::AttemptedWithoutOutcome
                    | ProviderStartReceiptEvidence::IncoherentWithAttempt
                    | ProviderStartReceiptEvidence::IncoherentWithoutAttempt => (
                        OrchestratorWakeState::Uncertain,
                        "ambiguous ReviewFindings provider attempt retained while dispatch is paused",
                    ),
                }
            }
            _ => return Ok(false),
        };
        if next_wake_state == OrchestratorWakeState::Uncertain
            && !matches!(attempt.state.as_str(), "uncertain" | "completed" | "failed")
        {
            let changed = OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                &*self.db,
                db::TransitionOrchestratorWakeExecution {
                    wake_id: wake.id.clone(),
                    attempt_number: attempt.attempt_number,
                    execution_id: execution.id.clone(),
                    lease_owner: Some(self.lease_owner.clone()),
                    expected_state: Some(attempt.state.clone()),
                    state: "uncertain".to_owned(),
                    last_error: Some(Some(last_error.to_owned())),
                    updated_at: now_rfc3339(),
                },
            )
            .await?;
            if !changed {
                tracing::info!(
                    task_id = %request.task_id,
                    request_id = %request.id,
                    execution_id,
                    "paused ReviewFindings attempt advanced while uncertainty was being recorded"
                );
            }
        }
        let changed = OrchestratorWakeRepo::transition_orchestrator_wake(
            &*self.db,
            db::TransitionOrchestratorWake {
                id: wake.id.clone(),
                expected_state: Some(OrchestratorWakeState::Leased),
                lease_owner: Some(self.lease_owner.clone()),
                state: next_wake_state,
                available_at: None,
                current_attempt: Some(Some(attempt.attempt_number)),
                last_error: Some(Some(last_error.to_owned())),
                updated_at: now_rfc3339(),
            },
        )
        .await?;
        if !changed {
            tracing::info!(
                task_id = %request.task_id,
                request_id = %request.id,
                execution_id,
                "paused ReviewFindings attempt advanced concurrently; retaining its durable result"
            );
        }
        if next_wake_state == OrchestratorWakeState::Uncertain {
            let coordination = crate::task_coordination::TaskCoordinationService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            );
            if let Err(error) = coordination
                .mark_request_uncertain(request, last_error)
                .await
            {
                tracing::warn!(
                    task_id = %request.task_id,
                    request_id = %request.id,
                    %error,
                    "paused ReviewFindings request remains recoverable after uncertainty transition conflict"
                );
            }
        }
        Ok(true)
    }

    async fn defer_wake(&self, wake: &OrchestratorWake, reason: &str) -> Result<()> {
        self.transition_wake_to_pending(wake, reason, None).await
    }

    /// A durable NoAttempt result closes the failed attempt. Clear its number
    /// when deferring so the next dispatch records a fresh, explicit attempt.
    async fn defer_wake_after_no_attempt(
        &self,
        wake: &OrchestratorWake,
        reason: &str,
    ) -> Result<()> {
        self.transition_wake_to_pending(wake, reason, Some(None))
            .await
    }

    async fn transition_wake_to_pending(
        &self,
        wake: &OrchestratorWake,
        reason: &str,
        current_attempt: Option<Option<i64>>,
    ) -> Result<()> {
        let now = now_rfc3339();
        OrchestratorWakeRepo::transition_orchestrator_wake(
            &*self.db,
            db::TransitionOrchestratorWake {
                id: wake.id.clone(),
                expected_state: Some(OrchestratorWakeState::Leased),
                lease_owner: Some(self.lease_owner.clone()),
                state: OrchestratorWakeState::Pending,
                available_at: Some(add_duration(&now, RETRY_DELAY)),
                current_attempt,
                last_error: Some(Some(reason.to_owned())),
                updated_at: now,
            },
        )
        .await?;
        Ok(())
    }

    async fn fail_context(
        &self,
        wake: &OrchestratorWake,
        request: Option<&db::TaskCoordinationRequest>,
        reason: &str,
    ) -> Result<()> {
        if let Some(request) = request {
            crate::task_coordination::TaskCoordinationService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            )
            .mark_request_failed(request, "coordination.context_invalid", reason)
            .await?;
        }
        self.fail_wake(wake, reason).await
    }

    async fn fail_wake(&self, wake: &OrchestratorWake, reason: &str) -> Result<()> {
        OrchestratorWakeRepo::transition_orchestrator_wake(
            &*self.db,
            db::TransitionOrchestratorWake {
                id: wake.id.clone(),
                expected_state: Some(OrchestratorWakeState::Leased),
                lease_owner: Some(self.lease_owner.clone()),
                state: OrchestratorWakeState::Failed,
                available_at: None,
                current_attempt: None,
                last_error: Some(Some(reason.to_owned())),
                updated_at: now_rfc3339(),
            },
        )
        .await?;
        Ok(())
    }

    async fn make_uncertain(
        &self,
        wake: &OrchestratorWake,
        attempt: &OrchestratorWakeExecution,
        reason: &str,
    ) -> Result<()> {
        let Some((current_wake, current_attempt)) =
            OrchestratorWakeRepo::get_orchestrator_wake_by_execution(
                &*self.db,
                &attempt.execution_id,
            )
            .await?
        else {
            return Ok(());
        };
        if current_wake.id != wake.id
            || current_wake.state != OrchestratorWakeState::Leased
            || current_wake.lease_owner.as_deref() != Some(self.lease_owner.as_str())
            || current_wake.current_attempt != Some(attempt.attempt_number)
            || matches!(current_attempt.state.as_str(), "completed" | "failed")
        {
            // A terminal event may have won the race while Harness Start was
            // returning. Never overwrite that durable outcome with uncertainty.
            return Ok(());
        }
        let changed = OrchestratorWakeRepo::transition_orchestrator_wake_execution(
            &*self.db,
            db::TransitionOrchestratorWakeExecution {
                wake_id: current_wake.id.clone(),
                attempt_number: current_attempt.attempt_number,
                execution_id: current_attempt.execution_id.clone(),
                lease_owner: Some(self.lease_owner.clone()),
                expected_state: Some(current_attempt.state),
                state: "uncertain".to_owned(),
                last_error: Some(Some(reason.to_owned())),
                updated_at: now_rfc3339(),
            },
        )
        .await?;
        if !changed {
            return Ok(());
        }
        OrchestratorWakeRepo::transition_orchestrator_wake(
            &*self.db,
            db::TransitionOrchestratorWake {
                id: current_wake.id.clone(),
                expected_state: Some(OrchestratorWakeState::Leased),
                lease_owner: Some(self.lease_owner.clone()),
                state: OrchestratorWakeState::Uncertain,
                available_at: None,
                current_attempt: None,
                last_error: Some(Some(reason.to_owned())),
                updated_at: now_rfc3339(),
            },
        )
        .await?;
        if let Some(request) =
            TaskCoordinationRepo::get_task_coordination_request_by_wake(&*self.db, &current_wake.id)
                .await?
        {
            crate::task_coordination::TaskCoordinationService::new(
                Arc::clone(&self.db),
                Arc::clone(&self.event_bus),
            )
            .mark_request_uncertain(&request, reason)
            .await
            .ok();
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchOutcome {
    Idle,
    Dispatched,
    Retried,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderStartReceiptEvidence {
    NoAttempt,
    Accepted,
    Rejected,
    Uncertain,
    AttemptedWithoutOutcome,
    IncoherentWithAttempt,
    IncoherentWithoutAttempt,
}

impl OrchestratorAction {
    fn policy_kind(&self) -> OrchestratorActionKind {
        match self {
            Self::Message { .. } => OrchestratorActionKind::Message,
            Self::Handoff { .. } => OrchestratorActionKind::Handoff,
            Self::CreateWorkUnit { .. } => OrchestratorActionKind::CreateWorkUnit,
            Self::Proposal { .. } => OrchestratorActionKind::Proposal,
            Self::RepairReviewReport { .. } => OrchestratorActionKind::RepairReviewReport,
            Self::RequestValidation(_) => OrchestratorActionKind::RequestValidation,
            Self::AskHuman(_) => OrchestratorActionKind::AskHuman,
            Self::ProposeReplan(_) => OrchestratorActionKind::ProposeReplan,
        }
    }

    fn action_type(&self) -> &'static str {
        match self {
            Self::Message { .. } => "message",
            Self::Handoff { .. } => "handoff",
            Self::CreateWorkUnit { .. } => "work_unit",
            Self::Proposal { .. } => "proposal",
            Self::RepairReviewReport { .. } => "review_report_repair",
            Self::RequestValidation(_) => "request_validation",
            Self::AskHuman(_) => "ask_human",
            Self::ProposeReplan(_) => "propose_replan",
        }
    }
}

impl ActionTarget {
    fn into_domain(self) -> Result<CollaborationTarget> {
        match self {
            Self::Task => Ok(CollaborationTarget::Task),
            Self::Role { task_role_id }
                if !task_role_id.trim().is_empty() && task_role_id.len() <= 128 =>
            {
                Ok(CollaborationTarget::Role(task_role_id))
            }
            Self::Role { .. } => Err(invalid_action(
                "Action target TaskRole id is empty or oversized",
            )),
            Self::Actor {
                actor_kind,
                actor_id,
            } if !actor_id.trim().is_empty() && actor_id.len() <= 128 => {
                let actor = match actor_kind.as_str() {
                    "human" => ActorRef::Human(actor_id),
                    "agent" => ActorRef::Agent(actor_id),
                    _ => return Err(invalid_action("Action target Actor kind is unsupported")),
                };
                Ok(CollaborationTarget::Actor(actor))
            }
            Self::Actor { .. } => Err(invalid_action(
                "Action target Actor id is empty or oversized",
            )),
        }
    }
}

fn work_unit_context_matches(
    expected_work_unit_id: Option<&str>,
    record_work_unit_id: Option<&str>,
) -> bool {
    expected_work_unit_id.is_none_or(|expected| record_work_unit_id == Some(expected))
}

fn wake_uses_current_policy(wake: &OrchestratorWake) -> bool {
    wake.policy_ref == POLICY_REF
        && wake.policy_version == POLICY_VERSION
        && wake.policy_digest == current_policy_digest()
}

fn task_role_policy_digest(policy_json: &str) -> String {
    hex::encode(sha2::Sha256::digest(policy_json.as_bytes()))
}

fn terminal_event_matches_execution(event_type: &str, status: &ExecutionStatus) -> bool {
    match event_type {
        "execution.completed" => status == &ExecutionStatus::Completed,
        "execution.failed" | "execution.stalled" => status == &ExecutionStatus::Failed,
        "execution.cancelled" => status == &ExecutionStatus::Cancelled,
        _ => false,
    }
}

fn provider_start_event_matches_execution(event: &DomainEvent, execution: &db::Execution) -> bool {
    let actor = execution.actor_ref();
    event.entity_type == "execution"
        && event.entity_id == execution.id
        && event.actor_type
            == actor
                .as_ref()
                .map(|actor| actor.kind().to_string())
                .unwrap_or_default()
        && event.actor_id.as_deref() == actor.as_ref().map(|actor| actor.id())
        && event.scope_type == "task"
        && event.scope_id == execution.task_id
        && event.correlation_id == execution.id
        && event.causation_id == execution.parent_execution_id
        && event.causation_depth == i64::from(execution.parent_execution_id.is_some())
        && event.dedupe_key.as_deref()
            == Some(format!("{}:{}", event.event_type, execution.id).as_str())
}

fn terminal_reconciliation_state(
    wake: &OrchestratorWake,
    attempt: &OrchestratorWakeExecution,
) -> Option<OrchestratorWakeState> {
    match wake.state {
        OrchestratorWakeState::Running | OrchestratorWakeState::Uncertain => Some(wake.state),
        OrchestratorWakeState::Leased
            if matches!(
                attempt.state.as_str(),
                "start_requested" | "running" | "uncertain"
            ) =>
        {
            // An Execution may reach a durable terminal state while its
            // Harness Start caller still holds the wake lease. The terminal
            // event must win that race instead of being receipted and lost.
            Some(OrchestratorWakeState::Leased)
        }
        _ => None,
    }
}

fn work_unit_proposal_matches(
    expected_work_unit_id: Option<&str>,
    target_kind: ProposalTargetKind,
    target_id: &str,
) -> bool {
    expected_work_unit_id
        .is_none_or(|expected| target_kind == ProposalTargetKind::WorkUnit && target_id == expected)
}

fn action_work_unit_matches(
    expected_work_unit_id: Option<&str>,
    action_work_unit_id: Option<&str>,
) -> bool {
    expected_work_unit_id.is_none_or(|expected| action_work_unit_id == Some(expected))
}

fn is_protected_action(action: &str) -> bool {
    matches!(
        action,
        "stop" | "cancel" | "reassign" | "discard" | "invalidate" | "merge" | "override"
    )
}

fn invalid_action(message: impl Into<String>) -> ServiceError {
    ServiceError::InvalidOperation {
        message: message.into(),
    }
}

fn validate_action_policy(
    policy: &TaskRoleOrchestratorPolicy,
    actions: &[OrchestratorAction],
) -> Result<()> {
    if actions.len() > policy.action_limit() {
        return Err(invalid_action(
            "orchestrator response exceeds the TaskRole action limit",
        ));
    }
    if actions
        .iter()
        .filter(|action| matches!(action, OrchestratorAction::CreateWorkUnit { .. }))
        .count()
        > policy.work_unit_limit()
    {
        return Err(invalid_action(
            "orchestrator response exceeds the TaskRole WorkUnit creation limit",
        ));
    }
    if actions.iter().any(|action| !policy.permits(action)) {
        return Err(invalid_action(
            "orchestrator response contains an action denied by the TaskRole policy",
        ));
    }
    Ok(())
}

fn select_orchestrator_targets<'a>(
    mode: Option<CoordinationMode>,
    orchestrator_role_id: &str,
    orchestrator_role_name: &str,
    members: &'a [RoleMembership],
    work_unit: Option<&WorkUnit>,
    target: &WakeTarget,
) -> Vec<&'a RoleMembership> {
    let exact_actor = |actor: &ActorRef| {
        members.iter().find(|membership| {
            membership.status == RoleMembershipStatus::Active
                && membership.actor_kind.to_string() == actor.kind().to_string()
                && membership.actor_id == actor.id()
        })
    };
    match target {
        WakeTarget::Actor(actor) => exact_actor(actor).into_iter().collect(),
        WakeTarget::Role(role_id) if role_id == orchestrator_role_id => match mode {
            Some(CoordinationMode::Collaborative) => members
                .iter()
                .filter(|member| member.status == RoleMembershipStatus::Active)
                .collect(),
            Some(CoordinationMode::Partitioned) => {
                if let Some(unit) = work_unit.filter(|unit| unit.role == orchestrator_role_name) {
                    unit.assigned_actor
                        .as_ref()
                        .and_then(exact_actor)
                        .into_iter()
                        .collect()
                } else {
                    only_member(members)
                }
            }
            Some(CoordinationMode::Independent) | None => only_member(members),
        },
        WakeTarget::Role(_) => Vec::new(),
        WakeTarget::Task => match mode {
            Some(CoordinationMode::Collaborative) => members
                .iter()
                .filter(|member| member.status == RoleMembershipStatus::Active)
                .collect(),
            Some(CoordinationMode::Partitioned) => work_unit
                .filter(|unit| unit.role == orchestrator_role_name)
                .and_then(|unit| unit.assigned_actor.as_ref())
                .and_then(exact_actor)
                .into_iter()
                .collect(),
            Some(CoordinationMode::Independent) | None => Vec::new(),
        },
    }
}

fn only_member(members: &[RoleMembership]) -> Vec<&RoleMembership> {
    let mut active = members
        .iter()
        .filter(|member| member.status == RoleMembershipStatus::Active);
    let Some(first) = active.next() else {
        return Vec::new();
    };
    if active.next().is_some() {
        Vec::new()
    } else {
        vec![first]
    }
}

fn target_from_collaboration(target: CollaborationTarget) -> WakeTarget {
    match target {
        CollaborationTarget::Actor(actor) => WakeTarget::Actor(actor),
        CollaborationTarget::Role(role) => WakeTarget::Role(role),
        CollaborationTarget::Task => WakeTarget::Task,
    }
}

fn is_domain_event_hint(event: &ForgeEvent) -> bool {
    event.event_type == "domain_event.committed"
}

fn wake_depth_allowed(depth: i64) -> bool {
    // A wake creates an Execution-start event and that Execution may emit
    // one collaboration event. Keep both increments inside the depth ceiling.
    (0..15).contains(&depth)
}

fn execution_lifecycle_is_orchestrator_wake(
    event_type: &str,
    event_task_id: &str,
    execution_task_id: &str,
    has_orchestration_capability: bool,
) -> bool {
    matches!(
        event_type,
        "execution.started" | "execution.completed" | "execution.failed" | "execution.stalled"
    ) && event_task_id == execution_task_id
        && !has_orchestration_capability
}

fn event_is_authored_by_member(event: &DomainEvent, member: &RoleMembership) -> bool {
    event.actor_type == member.actor_kind.to_string()
        && event.actor_id.as_deref() == Some(member.actor_id.as_str())
}

fn parse_payload(event: &DomainEvent) -> Value {
    const MAX_EVENT_PAYLOAD_BYTES: usize = 16 * 1024;
    if event.payload_json.len() > MAX_EVENT_PAYLOAD_BYTES {
        return json!({
            "truncated": true,
            "byte_length": event.payload_json.len(),
            "sha256": hex::encode(sha2::Sha256::digest(event.payload_json.as_bytes())),
        });
    }
    serde_json::from_str(&event.payload_json).unwrap_or(Value::Null)
}

fn recent_page(limit: i64) -> PageRequest {
    PageRequest {
        cursor: None,
        limit,
        include_total: false,
        sort_by: SortBy::CreatedAt,
        sort_order: SortOrder::Desc,
    }
}

/// Returns the exact durable `available_at` for an availability wake. Valid
/// future deadlines are preserved; a due deadline becomes available now. A
/// missing or malformed deadline uses one bounded 15-minute park so it cannot
/// hot-loop. `None` means this is not a typed availability failure.
fn executor_availability_wake_at(execution: &db::Execution, now: &str) -> Option<String> {
    availability_wake_at(executor_availability_hint(execution), now)
}

#[cfg(test)]
fn executor_availability_wake_at_from_snapshot(
    status: &ExecutionStatus,
    snapshot: Option<&str>,
    now: &str,
) -> Option<String> {
    availability_wake_at(
        executor_availability_hint_from_snapshot(status, snapshot),
        now,
    )
}

fn availability_wake_at(hint: ExecutorAvailabilityHint, now: &str) -> Option<String> {
    match hint {
        ExecutorAvailabilityHint::NotApplicable => None,
        ExecutorAvailabilityHint::RetryAt(retry_at) => {
            let now_time = DateTime::parse_from_rfc3339(now)
                .ok()
                .map(|value| value.with_timezone(&Utc));
            if now_time.is_some_and(|now_time| retry_at > now_time) {
                Some(retry_at.to_rfc3339())
            } else {
                Some(now.to_owned())
            }
        }
        ExecutorAvailabilityHint::MissingRetryAt | ExecutorAvailabilityHint::InvalidRetryAt => {
            Some(add_duration(now, AVAILABILITY_RETRY_DELAY))
        }
    }
}

fn add_seconds(value: &str, seconds: i64) -> String {
    DateTime::parse_from_rfc3339(value)
        .map(|time| (time + Duration::seconds(seconds)).to_rfc3339())
        .unwrap_or_else(|_| (Utc::now() + Duration::seconds(seconds)).to_rfc3339())
}

fn add_duration(value: &str, duration: Duration) -> String {
    DateTime::parse_from_rfc3339(value)
        .map(|time| (time + duration).to_rfc3339())
        .unwrap_or_else(|_| (Utc::now() + duration).to_rfc3339())
}

fn truncate(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let result = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{result}[truncated]")
    } else {
        result
    }
}

fn orchestrator_action_examples(
    task_id: &str,
    work_unit_id: Option<&str>,
    context: &Value,
) -> OrchestratorResponse {
    // Describe the existing typed output, rather than asking the harness to
    // guess required fields from action names alone.
    let mut response = OrchestratorResponse {
        actions: vec![
            OrchestratorAction::Message {
                target: ActionTarget::Task,
                work_unit_id: None,
                body: "A concise coordination message".to_owned(),
            },
            OrchestratorAction::Handoff {
                target: ActionTarget::Role {
                    task_role_id: "exact-task-role-id".to_owned(),
                },
                work_unit_id: None,
                intent: HandoffIntent::Delegation,
            },
            OrchestratorAction::CreateWorkUnit {
                title: "Bounded deliverable".to_owned(),
                scope: "Exact executable scope and acceptance criteria".to_owned(),
                role: "exact-existing-role-name".to_owned(),
                parent_work_unit_id: None,
                assigned_actor: Some(ActionActorRef {
                    actor_kind: "agent".to_owned(),
                    actor_id: "exact-active-member-id".to_owned(),
                }),
                requires_integration: false,
                review_subject: None,
            },
            OrchestratorAction::Proposal {
                target: ProposalTarget {
                    kind: if work_unit_id.is_some() {
                        ProposalTargetKind::WorkUnit
                    } else {
                        ProposalTargetKind::Task
                    },
                    id: work_unit_id.unwrap_or(task_id).to_owned(),
                },
                action: "stop".to_owned(),
                reason: "Explain why a decision is needed".to_owned(),
                target_version: Some(
                    work_unit_id
                        .and_then(|id| {
                            context["work_units"]
                                .as_array()?
                                .iter()
                                .find(|unit| unit["id"].as_str() == Some(id))?["version"]
                                .as_i64()
                        })
                        .or_else(|| {
                            work_unit_id
                                .is_none()
                                .then(|| context["task"]["version"].as_i64())
                                .flatten()
                        })
                        .unwrap_or(1),
                ),
                target_digest: None,
            },
        ],
    };
    if let Some(source) = context["review_report_repair"]["source_execution_id"].as_str() {
        response.actions.retain(|action| {
            matches!(
                action,
                OrchestratorAction::Message { .. } | OrchestratorAction::Proposal { .. }
            )
        });
        response.actions.insert(
            0,
            OrchestratorAction::RepairReviewReport {
                source_execution_id: source.to_owned(),
            },
        );
    }
    response
}

fn render_orchestrator_prompt(wake: &OrchestratorWake, context: &Value) -> String {
    let action_examples =
        orchestrator_action_examples(&wake.task_id, wake.work_unit_id.as_deref(), context);
    let examples =
        serde_json::to_string(&action_examples).expect("typed action examples serialize");
    format!(
        "You are the Actor holding the exact admitted orchestration-capable TaskRole for this Task. Direct work through collaboration records. This execution has a read-only isolated context and must not modify repository files.\n\
         Return exactly one JSON object with an `actions` array. Supported action types are `message`, `handoff`, `create_work_unit`, and `proposal`. WorkUnit creation is limited to four bounded records per Execution and never starts work by itself. A WorkUnit-scoped wake may only reference that exact WorkUnit and may create a child under it. A Handoff expresses work intent and never changes RoleMembership. A Proposal never executes its action. Its `action` must be exactly one of `stop`, `cancel`, `reassign`, `discard`, `invalidate`, `merge`, or `override`; put explanations in `reason`, and bind the current target version or digest. Do not put prose or integration requests in `action`. Authorized local WorkUnit integration and commit-range review scheduling are deterministic Forge operations; do not invent a proposal action to perform them. Terminal integration conflicts under a running prepare_and_execute authorization have a durable recovery plan owned by Forge and the selected coordinator. Follow integration_recoveries and their exact request/WorkUnit progress; do not create unlinked duplicate conflict work, ask the Human to merge manually, or repeat the original finding decisions. Report genuine operational blockers as messages; scope or authority decisions retain their typed Human decision path. Do not claim that stop, cancel, reassign, discard, invalidate, merge, or override occurred. If no action is needed, return `{{\"actions\":[]}}`.\n\
         Action shape examples (not a request to execute these actions): {examples}. Replace placeholder values with exact identities from context; do not invent fields or emit every example. For Actor targets use {{\"kind\":\"actor\",\"actor_kind\":\"human|agent\",\"actor_id\":\"exact-id\"}}.\n\
         Wake {} was caused by durable event {}. Runtime policy {} version {} digest {}; TaskRole policy version {} digest {}.\n\
         Task-scoped context follows as JSON:\n{}",
        wake.id,
        wake.event_id,
        wake.policy_ref,
        wake.policy_version,
        wake.policy_digest,
        wake.task_role_version,
        task_role_policy_digest(&wake.task_role_policy_json),
        context
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::{
        AgentProfileRepo, CreateAgentProfile, CreateProject, CreateRoleMembership, CreateTask,
        CreateTaskRole, ProjectRepo, RoleMembershipRepo, SelectAgentProfile, TaskRepo,
        TaskRoleRepo, User, UserRepo,
    };
    use sqlx::Row;

    mod correction_pair;
    mod project_batch_tests;

    #[test]
    fn correction_batch_rejection_is_terminal_without_swallowing_other_db_errors() {
        let error = normalize_correction_batch_rejection(ServiceError::Db(db::DbError::Check(
            "Review correction batch must bind its exact source, report, triage, scope, links and budget slot".into(),
        )));
        assert!(matches!(
            error,
            ServiceError::Coordination {
                code: "review.correction_batch_rejected",
                ..
            }
        ));
        for message in [
            "coordinated recovery may correct only exact current correct findings",
            "Coordinated range recovery requires the exact current authorized source and budget",
        ] {
            assert!(matches!(
                normalize_correction_batch_rejection(ServiceError::Db(db::DbError::Check(message.into()))),
                ServiceError::Coordination {
                    code: "review.correction_source_rejected",
                    message: retained,
                } if retained == message
            ));
        }
        for message in ["database is locked", "unrelated integrity rejection"] {
            assert!(matches!(
                normalize_correction_batch_rejection(ServiceError::Db(db::DbError::Check(message.into()))),
                ServiceError::Db(db::DbError::Check(retained)) if retained == message
            ));
        }
        let io = sqlx::Error::Io(std::io::Error::other("synthetic I/O failure"));
        assert!(matches!(
            normalize_correction_batch_rejection(ServiceError::Db(db::DbError::Sqlx(io))),
            ServiceError::Db(db::DbError::Sqlx(sqlx::Error::Io(_)))
        ));
        let error = normalize_correction_batch_rejection(ServiceError::Coordination {
            code: "coordination.paused",
            message: "paused before write".into(),
        });
        assert!(matches!(
            error,
            ServiceError::Coordination {
                code: "coordination.paused",
                ..
            }
        ));
    }

    type ProviderOverride = (
        Arc<dyn crate::daemon_transport::ExecutionProvider>,
        Arc<std::sync::atomic::AtomicUsize>,
        Arc<tokio::sync::Notify>,
    );
    type HarnessObservation = (api_types::HarnessInvocation, Option<String>, String);

    async fn test_user(database: &Arc<db::SqliteDb>, name: &str) -> String {
        let now = now_rfc3339();
        let id = new_uuid_v4();
        UserRepo::create_user(
            &**database,
            &User {
                id: id.clone(),
                email: format!("{id}@example.test"),
                password_hash: "test-only".to_owned(),
                display_name: Some(name.to_owned()),
                is_admin: false,
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("Human Actor creates");
        id
    }

    async fn select_test_agent_executor(
        database: &db::SqliteDb,
        agent_id: &str,
        executor_type: &str,
    ) {
        let agent = AgentRepo::get_by_id(database, agent_id)
            .await
            .expect("Agent loads")
            .expect("Agent exists");
        let current_profile = AgentProfileRepo::get_profile(database, &agent.profile_id)
            .await
            .expect("selected profile loads")
            .expect("selected profile exists");
        let profile_id = new_uuid_v4();
        let now = now_rfc3339();
        AgentProfileRepo::create_and_select_profile(
            database,
            CreateAgentProfile {
                id: profile_id.clone(),
                identity_id: agent_id.to_owned(),
                backend_kind: current_profile.backend_kind,
                executor_type: executor_type.to_owned(),
                provider: current_profile.provider,
                model: current_profile.model,
                reasoning_effort: current_profile.reasoning_effort,
                permission_policy: current_profile.permission_policy,
                prompt_template: current_profile.prompt_template,
                capabilities_json: current_profile.capabilities_json,
                tool_policy_json: current_profile.tool_policy_json,
                config_json: current_profile.config_json,
                credential_ref: current_profile.credential_ref,
                daemon_id: current_profile.daemon_id,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            SelectAgentProfile {
                identity_id: agent_id.to_owned(),
                profile_id,
                expected_version: agent.version,
                updated_at: now,
            },
        )
        .await
        .expect("new immutable profile is selected");
    }

    async fn test_admin_user(database: &Arc<db::SqliteDb>, name: &str) -> String {
        let now = now_rfc3339();
        let id = new_uuid_v4();
        UserRepo::create_user(
            &**database,
            &User {
                id: id.clone(),
                email: format!("{id}@example.test"),
                password_hash: "test-only".to_owned(),
                display_name: Some(name.to_owned()),
                is_admin: true,
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("administrator Actor creates");
        id
    }

    async fn test_project(database: &Arc<db::SqliteDb>, owner_id: &str) -> String {
        let now = now_rfc3339();
        let id = new_uuid_v4();
        let has_defaults: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
             WHERE type = 'table' AND name = 'project_task_role_defaults')",
        )
        .fetch_one(database.pool())
        .await
        .expect("Project defaults table lookup");
        if !has_defaults {
            sqlx::query(
                "INSERT INTO project (
                    id, name, settings, primary_repo_id, owner_id,
                    project_hooks_json, project_work_epoch, version, created_at, updated_at
                 ) VALUES (?, ?, '{}', NULL, ?, '[]', 0, 1, ?, ?)",
            )
            .bind(&id)
            .bind("PR6 durable wake fixture")
            .bind(owner_id)
            .bind(&now)
            .bind(&now)
            .execute(database.pool())
            .await
            .expect("pre-cutover project creates");
            return id;
        }
        ProjectRepo::create(
            &**database,
            CreateProject {
                id: id.clone(),
                name: "PR6 durable wake fixture".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: Some(owner_id.to_owned()),
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("project creates");
        id
    }

    async fn test_task(database: &Arc<db::SqliteDb>, project_id: &str, title: &str) -> String {
        let now = now_rfc3339();
        let id = new_uuid_v4();
        let lifecycle_table_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'task_lifecycle'
            )",
        )
        .fetch_one(database.pool())
        .await
        .expect("TaskLifecycle schema lookup");
        if lifecycle_table_exists {
            TaskRepo::create(
                &**database,
                CreateTask {
                    repositories: Vec::new(),
                    id: id.clone(),
                    project_id: project_id.to_owned(),
                    repo_id: None,
                    parent_task_id: None,
                    title: title.to_owned(),
                    description: None,
                    lifecycle_state: db::TaskLifecycleState::Ready,
                    is_automation: false,
                    priority: 0,
                    subtask_order: None,
                    merge_config: None,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
            )
            .await
            .expect("task creates");
        } else {
            sqlx::query(
                "INSERT INTO task (id, project_id, title, status, created_at, updated_at)
                 VALUES (?, ?, ?, 'todo', ?, ?)",
            )
            .bind(&id)
            .bind(project_id)
            .bind(title)
            .bind(&now)
            .bind(&now)
            .execute(database.pool())
            .await
            .expect("legacy task seeds before TaskLifecycle exists");
        }
        id
    }

    async fn grant_test_orchestration_capability(database: &Arc<db::SqliteDb>, role_id: &str) {
        let migrated: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'task_role_capability_configuration')",
        )
        .fetch_one(database.pool()).await.expect("capability schema lookup");
        if migrated {
            sqlx::query("UPDATE task_role_capability_configuration SET configuration_json = ?, updated_at = ? WHERE task_role_id = ?")
                .bind(r#"{"schema_version":1,"display_label":null,"capabilities":["orchestration"],"rework":null}"#)
                .bind(now_rfc3339()).bind(role_id).execute(database.pool()).await.expect("fixture explicitly grants orchestration capability");
        }
    }

    async fn test_orchestrator_role(
        database: &Arc<db::SqliteDb>,
        task_id: &str,
        mode: Option<CoordinationMode>,
        policy_json: &str,
    ) -> String {
        let now = now_rfc3339();
        let id = new_uuid_v4();
        let capability_schema: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'task_role_capability_configuration')",
        ).fetch_one(database.pool()).await.expect("fixture schema lookup");
        if !capability_schema {
            sqlx::query("INSERT INTO task_role (id, task_id, role, coordination_mode, policy_json, version, created_at, updated_at) VALUES (?, ?, 'orchestrator', ?, ?, 1, ?, ?)")
                .bind(&id).bind(task_id).bind(mode.map(|mode| mode.to_string()))
                .bind(policy_json).bind(&now).bind(&now)
                .execute(database.pool()).await.expect("historical TaskRole fixture inserts before capability migration");
            return id;
        }
        TaskRoleRepo::create(
            &**database,
            CreateTaskRole {
                id: id.clone(),
                task_id: task_id.to_owned(),
                role: "orchestrator".to_owned(),
                coordination_mode: mode,
                policy_json: policy_json.to_owned(),
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("canonical orchestrator TaskRole creates");
        grant_test_orchestration_capability(database, &id).await;
        id
    }

    async fn test_task_role_version(database: &Arc<db::SqliteDb>, role_id: &str) -> i64 {
        TaskRoleRepo::get_by_id(&**database, role_id)
            .await
            .expect("TaskRole lookup succeeds")
            .expect("TaskRole exists")
            .version
    }

    async fn test_membership(
        database: &Arc<db::SqliteDb>,
        role_id: &str,
        actor_id: &str,
        status: RoleMembershipStatus,
    ) -> String {
        let now = now_rfc3339();
        let id = new_uuid_v4();
        RoleMembershipRepo::add(
            &**database,
            CreateRoleMembership {
                id: id.clone(),
                task_role_id: role_id.to_owned(),
                actor_kind: ActorKind::Human,
                actor_id: actor_id.to_owned(),
                status,
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("TaskRole membership creates");
        id
    }

    async fn set_orchestrator_cursor_to_head(database: &Arc<db::SqliteDb>) {
        let now = now_rfc3339();
        let head: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM domain_event")
            .fetch_one(database.pool())
            .await
            .expect("domain-event head loads");
        sqlx::query(
            "INSERT INTO event_consumer_cursor (consumer_name, last_sequence, version, updated_at)
             VALUES ('task-orchestrator-wakes', ?, 1, ?)
             ON CONFLICT(consumer_name) DO UPDATE SET
                 last_sequence = excluded.last_sequence,
                 version = event_consumer_cursor.version + 1,
                 updated_at = excluded.updated_at",
        )
        .bind(head)
        .bind(now)
        .execute(database.pool())
        .await
        .expect("consumer cursor advances to its high-water mark");
    }

    struct ProviderStartFixture {
        database: Arc<db::SqliteDb>,
        service: Arc<TaskService>,
        runtime: OrchestratorRuntime,
        _workspace_root: tempfile::TempDir,
        project_id: String,
        task_id: String,
        agent_id: String,
        agent_owner_id: String,
        daemon_id: String,
        foreign_owner_id: String,
        role_id: String,
        membership_id: String,
        wake_id: String,
        execution_id: String,
        attempt_number: i64,
        lease_owner: String,
        provider_calls: Arc<std::sync::atomic::AtomicUsize>,
        provider_started: Arc<tokio::sync::Notify>,
    }

    async fn provider_start_fixture(
        claim_barrier: Option<Arc<tokio::sync::Barrier>>,
    ) -> ProviderStartFixture {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let started = Arc::new(tokio::sync::Notify::new());
        let provider: Arc<dyn crate::daemon_transport::ExecutionProvider> =
            Arc::new(FixedStartProvider {
                outcome: FixedStartOutcome::Accepted,
                calls: Arc::clone(&calls),
                started: Arc::clone(&started),
            });
        provider_start_fixture_with_options(
            claim_barrier,
            true,
            Some((provider, calls, started)),
            false,
        )
        .await
    }

    #[derive(Clone, Copy)]
    enum FixedStartOutcome {
        Accepted,
        Rejected,
        Uncertain,
    }

    struct FixedStartProvider {
        outcome: FixedStartOutcome,
        calls: Arc<std::sync::atomic::AtomicUsize>,
        started: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl crate::daemon_transport::ExecutionProvider for FixedStartProvider {
        async fn start(
            &self,
            params: api_types::ExecutionStartParams,
        ) -> std::result::Result<api_types::ExecutionStartResult, ServiceError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.started.notify_one();
            match self.outcome {
                FixedStartOutcome::Accepted => Ok(api_types::ExecutionStartResult {
                    execution_id: params.execution_id,
                    accepted: true,
                }),
                FixedStartOutcome::Rejected => Ok(api_types::ExecutionStartResult {
                    execution_id: params.execution_id,
                    accepted: false,
                }),
                FixedStartOutcome::Uncertain => Err(ServiceError::invalid_operation(
                    "test provider lost its response after accepting the request",
                )),
            }
        }

        async fn cancel(
            &self,
            params: api_types::ExecutionCancelParams,
        ) -> std::result::Result<api_types::ExecutionCancelResult, ServiceError> {
            Ok(api_types::ExecutionCancelResult {
                execution_id: params.execution_id,
                cancelled: true,
            })
        }
    }

    async fn provider_start_pending_fixture(
        claim_barrier: Option<Arc<tokio::sync::Barrier>>,
        outcome: FixedStartOutcome,
    ) -> ProviderStartFixture {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let started = Arc::new(tokio::sync::Notify::new());
        let provider: Arc<dyn crate::daemon_transport::ExecutionProvider> =
            Arc::new(FixedStartProvider {
                outcome,
                calls: Arc::clone(&calls),
                started: Arc::clone(&started),
            });
        provider_start_fixture_with_options(
            claim_barrier,
            false,
            Some((provider, calls, started)),
            false,
        )
        .await
    }

    async fn cross_account_provider_start_fixture() -> ProviderStartFixture {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let started = Arc::new(tokio::sync::Notify::new());
        let provider: Arc<dyn crate::daemon_transport::ExecutionProvider> =
            Arc::new(FixedStartProvider {
                outcome: FixedStartOutcome::Accepted,
                calls: Arc::clone(&calls),
                started: Arc::clone(&started),
            });
        provider_start_fixture_with_options(None, false, Some((provider, calls, started)), true)
            .await
    }

    async fn provider_start_receipt_count(
        database: &Arc<db::SqliteDb>,
        execution_id: &str,
        event_type: &str,
    ) -> i64 {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE entity_id = ? AND entity_type = 'execution' AND event_type = ?",
        )
        .bind(execution_id)
        .bind(event_type)
        .fetch_one(database.pool())
        .await
        .expect("provider Start receipt count loads")
    }

    async fn dispatched_provider_start(
        fixture: &ProviderStartFixture,
    ) -> (
        db::Execution,
        db::OrchestratorWakeExecution,
        db::OrchestratorWake,
    ) {
        let (execution_id, attempt_number): (String, i64) = sqlx::query_as(
            "SELECT execution_id, attempt_number FROM orchestrator_wake_execution
             WHERE wake_id = ? ORDER BY attempt_number DESC LIMIT 1",
        )
        .bind(&fixture.wake_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("exact dispatched attempt loads");
        let execution = ExecutionRepo::get_by_id(&*fixture.database, &execution_id)
            .await
            .expect("dispatched Execution loads")
            .expect("dispatched Execution exists");
        let (wake, attempt) = OrchestratorWakeRepo::get_orchestrator_wake_by_execution(
            &*fixture.database,
            &execution_id,
        )
        .await
        .expect("Wake and exact attempt load")
        .expect("Wake and exact attempt exist");
        assert_eq!(wake.id, fixture.wake_id);
        assert_eq!(attempt.attempt_number, attempt_number);
        (execution, attempt, wake)
    }

    async fn provider_start_fixture_with_options(
        claim_barrier: Option<Arc<tokio::sync::Barrier>>,
        prepare_start: bool,
        provider_override: Option<ProviderOverride>,
        cross_account_project: bool,
    ) -> ProviderStartFixture {
        use db::{
            AgentStatus, CreateAgent, CreateDomainEvent, DaemonRepo, DaemonStatus, DomainEventRepo,
            OrchestratorWakeRepo, TaskRoleRepo, UpdateDaemonReport, UpsertDaemon,
        };

        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations(&pool).await.expect("schema migrates");
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(16));
        let agent_owner_id = test_user(&database, "Provider start fixture Agent owner").await;
        let foreign_owner_id = test_user(&database, "Provider start fixture other account").await;
        let project_owner_id = if cross_account_project {
            foreign_owner_id.as_str()
        } else {
            agent_owner_id.as_str()
        };
        let project_id = test_project(&database, project_owner_id).await;
        let task_id = test_task(&database, &project_id, "Provider start authority").await;

        let now = now_rfc3339();
        let daemon_id = new_uuid_v4();
        DaemonRepo::upsert_by_machine_id(
            &*database,
            UpsertDaemon {
                id: daemon_id.clone(),
                machine_id: format!("provider-start-{daemon_id}"),
                hostname: "provider-start-fixture".to_owned(),
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                agent_version: None,
                labels_json: "{}".to_owned(),
                status: DaemonStatus::Online,
                registration_token_hash: Some("fixture-daemon-registration-token-hash".to_owned()),
                owner_id: Some(agent_owner_id.clone()),
                visibility: "global".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("externally registered daemon creates");
        DaemonRepo::update_report(
            &*database,
            UpdateDaemonReport {
                id: daemon_id.clone(),
                detected_clis_json: r#"[{"kind":"codex","availability":"authenticated"}]"#
                    .to_owned(),
                labels_json: None,
                status: DaemonStatus::Online,
                last_report_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Codex capability is advertised");

        let agent_id = new_uuid_v4();
        AgentRepo::create(
            &*database,
            CreateAgent {
                id: agent_id.clone(),
                name: "PR13 orchestrator".to_owned(),
                description: None,
                executor_type: "codex".to_owned(),
                model: None,
                reasoning_effort: None,
                permission_policy: None,
                prompt_template: None,
                capabilities_json: "[]".to_owned(),
                config_json: "{}".to_owned(),
                credential_ref: None,
                daemon_id: Some(daemon_id.clone()),
                max_concurrent_tasks: 2,
                heartbeat_interval_seconds: 30,
                max_missed_heartbeats: 3,
                status: AgentStatus::Idle,
                last_heartbeat_at: None,
                is_default: false,
                paused: false,
                owner_id: Some(agent_owner_id.clone()),
                visibility: "global".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("CLI Agent creates");

        let role_id = test_orchestrator_role(
            &database,
            &task_id,
            Some(CoordinationMode::Collaborative),
            "{}",
        )
        .await;

        let provider_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let provider_started = Arc::new(tokio::sync::Notify::new());
        let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut execution_registry = executors::HarnessAdapterRegistry::new();
        execution_registry.register(Box::new(Pr6RecordingHarnessAdapter {
            response: r#"{"actions":[]}"#.to_owned(),
            observed,
            calls: Some(Arc::clone(&provider_calls)),
            started: Some(Arc::clone(&provider_started)),
        }));
        let _workspace_root = tempfile::tempdir().expect("workspace root creates");
        let mut task_service = TaskService::new(Arc::clone(&database), Arc::clone(&event_bus))
            .with_workspace_root(_workspace_root.path().to_path_buf())
            .with_task_executor(Arc::new(executors::AdapterExecutor::new(Arc::new(
                execution_registry,
            ))))
            .with_adapter_registry(Arc::new(cli_adapters::default_registry()));
        if let Some(barrier) = claim_barrier {
            task_service = task_service.with_provider_start_claim_barrier(barrier);
        }
        if let Some((provider, _, _)) = provider_override.as_ref() {
            task_service = task_service.with_execution_provider_override(Arc::clone(provider));
        }
        let service = Arc::new(task_service);
        let membership = service
            .add_task_role_member(
                &task_id,
                "orchestrator",
                api_types::ActorRef::Agent(agent_id.clone()),
            )
            .await
            .expect("global Agent remains eligible for orchestrator TaskRole membership");
        let membership_id = membership.id;
        let runtime = OrchestratorRuntime::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
            Arc::clone(&service),
        );
        let source_event = DomainEventRepo::append_event(
            &*database,
            CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "task.transitioned".to_owned(),
                entity_type: "task".to_owned(),
                entity_id: task_id.clone(),
                actor_type: "system".to_owned(),
                actor_id: None,
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: None,
                payload_json: "{}".to_owned(),
                created_at: now_rfc3339(),
            },
        )
        .await
        .expect("durable source event appends");
        assert_eq!(
            runtime
                .admit_signal(
                    &source_event,
                    WakeSignal {
                        work_unit_id: None,
                        target: WakeTarget::Actor(ActorRef::Agent(agent_id.clone())),
                    },
                )
                .await
                .expect("exact orchestrator wake admits"),
            1
        );
        let wake_id: String = sqlx::query_scalar(
            "SELECT id FROM orchestrator_wake WHERE event_id = ? AND task_id = ?",
        )
        .bind(&source_event.id)
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("exact wake id loads");
        let (lease_owner, execution_id, attempt_number) = if prepare_start {
            let lease_owner = "pr13-provider-start-fixture".to_owned();
            let wake = OrchestratorWakeRepo::claim_orchestrator_wake(
                &*database,
                db::ClaimOrchestratorWake {
                    lease_owner: lease_owner.clone(),
                    now: now_rfc3339(),
                    leased_until: "2099-01-01T00:00:00Z".to_owned(),
                },
            )
            .await
            .expect("wake claim succeeds")
            .expect("wake is pending");
            let execution_id = new_uuid_v4();
            let attempt = OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
                &*database,
                db::ReserveOrchestratorWakeExecution {
                    wake_id: wake.id.clone(),
                    lease_owner: lease_owner.clone(),
                    execution_id: execution_id.clone(),
                    now: now_rfc3339(),
                },
            )
            .await
            .expect("exact wake attempt reserves");
            let wake = OrchestratorWakeRepo::get_orchestrator_wake(&*database, &wake_id)
                .await
                .expect("wake reloads after attempt reservation")
                .expect("wake remains present");
            let execution = service
                .dispatch_orchestrator_execution(
                    &wake,
                    &attempt,
                    &lease_owner,
                    "orchestrate".to_owned(),
                )
                .await
                .expect("exact orchestrator Execution admits");
            assert_eq!(execution.id, execution_id);
            assert!(
                OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                    &*database,
                    db::TransitionOrchestratorWakeExecution {
                        wake_id: wake.id.clone(),
                        attempt_number: attempt.attempt_number,
                        execution_id: execution_id.clone(),
                        lease_owner: Some(lease_owner.clone()),
                        expected_state: Some("reserved".to_owned()),
                        state: "start_requested".to_owned(),
                        last_error: None,
                        updated_at: now_rfc3339(),
                    },
                )
                .await
                .expect("attempt transitions before provider Start")
            );
            (lease_owner, execution_id, attempt.attempt_number)
        } else {
            (String::new(), String::new(), 0)
        };

        // Keep the role lookup here so the fixture proves its exact durable role.
        assert!(TaskRoleRepo::get_by_id(&*database, &role_id)
            .await
            .expect("TaskRole loads")
            .is_some());
        ProviderStartFixture {
            database,
            service,
            runtime,
            _workspace_root,
            project_id,
            task_id,
            agent_id,
            agent_owner_id,
            daemon_id,
            foreign_owner_id,
            role_id,
            membership_id,
            wake_id,
            execution_id,
            attempt_number,
            lease_owner,
            provider_calls: provider_override
                .as_ref()
                .map(|(_, calls, _)| Arc::clone(calls))
                .unwrap_or(provider_calls),
            provider_started: provider_override
                .as_ref()
                .map(|(_, _, started)| Arc::clone(started))
                .unwrap_or(provider_started),
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum OrchestratorClaimMutation {
        SuspendMembership,
        ChangeProjectOwner,
        ChangeTaskRolePolicy,
        FailWake,
        ExpireWakeLease,
        FailAttempt,
        ReplaceAttempt,
    }

    async fn assert_orchestrator_provider_claim_rejects_race(mutation: OrchestratorClaimMutation) {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let fixture = provider_start_fixture(Some(Arc::clone(&barrier))).await;
        let start_service = Arc::clone(&fixture.service);
        let execution_id = fixture.execution_id.clone();
        let mut start =
            tokio::spawn(async move { start_service.start_execution(execution_id).await });
        tokio::time::timeout(std::time::Duration::from_secs(20), barrier.wait())
            .await
            .expect("Start reaches the deterministic preclaim barrier");

        match mutation {
            OrchestratorClaimMutation::SuspendMembership => {
                let membership =
                    RoleMembershipRepo::get(&*fixture.database, &fixture.membership_id)
                        .await
                        .expect("membership loads")
                        .expect("membership exists");
                RoleMembershipRepo::update(
                    &*fixture.database,
                    db::UpdateRoleMembership {
                        id: membership.id,
                        expected_version: membership.version,
                        status: RoleMembershipStatus::Suspended,
                        updated_at: now_rfc3339(),
                        ended_at: None,
                    },
                )
                .await
                .expect("membership suspends after preflight");
            }
            OrchestratorClaimMutation::ChangeProjectOwner => {
                let task = TaskRepo::get_by_id(&*fixture.database, &fixture.task_id, false)
                    .await
                    .expect("Task loads")
                    .expect("Task exists");
                let changed = sqlx::query("UPDATE project SET owner_id = ? WHERE id = ?")
                    .bind(&fixture.foreign_owner_id)
                    .bind(&task.project_id)
                    .execute(fixture.database.pool())
                    .await
                    .expect("Project owner changes after Start preflight");
                assert_eq!(changed.rows_affected(), 1);
                let (project_owner, agent_owner): (Option<String>, Option<String>) =
                    sqlx::query_as(
                        "SELECT project.owner_id, agent.owner_id
                         FROM project
                         JOIN agent_current AS agent ON agent.id = ?
                         WHERE project.id = ?",
                    )
                    .bind(&fixture.agent_id)
                    .bind(&task.project_id)
                    .fetch_one(fixture.database.pool())
                    .await
                    .expect("changed Project and Agent owners load");
                assert_eq!(
                    project_owner.as_deref(),
                    Some(fixture.foreign_owner_id.as_str())
                );
                assert_eq!(
                    agent_owner.as_deref(),
                    Some(fixture.agent_owner_id.as_str())
                );
                assert_ne!(project_owner, agent_owner);
                assert_eq!(task.project_id, fixture.project_id);
                let execution = ExecutionRepo::get_by_id(&*fixture.database, &fixture.execution_id)
                    .await
                    .expect("admitted Execution loads")
                    .expect("admitted Execution exists");
                assert_eq!(execution.role, "orchestrator");
            }
            OrchestratorClaimMutation::ChangeTaskRolePolicy => {
                let role = TaskRoleRepo::get_by_id(&*fixture.database, &fixture.role_id)
                    .await
                    .expect("TaskRole loads")
                    .expect("TaskRole exists");
                TaskRoleRepo::update(
                    &*fixture.database,
                    db::UpdateTaskRole {
                        id: role.id,
                        expected_version: role.version,
                        coordination_mode: None,
                        policy_json: Some(r#"{"automatic_orchestration":false}"#.to_owned()),
                        updated_at: now_rfc3339(),
                    },
                )
                .await
                .expect("TaskRole policy changes after preflight");
            }
            OrchestratorClaimMutation::FailWake => {
                let changed = sqlx::query(
                    "UPDATE orchestrator_wake
                     SET state = 'failed', lease_owner = NULL, lease_until = NULL,
                         version = version + 1, updated_at = ? WHERE id = ?",
                )
                .bind(now_rfc3339())
                .bind(&fixture.wake_id)
                .execute(fixture.database.pool())
                .await
                .expect("fixture revokes the wake after preflight");
                assert_eq!(changed.rows_affected(), 1);
            }
            OrchestratorClaimMutation::ExpireWakeLease => {
                let changed = sqlx::query(
                    "UPDATE orchestrator_wake
                     SET lease_until = '2000-01-01T00:00:00Z', version = version + 1,
                         updated_at = ? WHERE id = ?",
                )
                .bind(now_rfc3339())
                .bind(&fixture.wake_id)
                .execute(fixture.database.pool())
                .await
                .expect("fixture expires the wake lease after preflight");
                assert_eq!(changed.rows_affected(), 1);
            }
            OrchestratorClaimMutation::FailAttempt => {
                assert!(
                    OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                        &*fixture.database,
                        db::TransitionOrchestratorWakeExecution {
                            wake_id: fixture.wake_id.clone(),
                            attempt_number: fixture.attempt_number,
                            execution_id: fixture.execution_id.clone(),
                            lease_owner: Some(fixture.lease_owner.clone()),
                            expected_state: Some("start_requested".to_owned()),
                            state: "failed".to_owned(),
                            last_error: Some(Some("attempt was superseded".to_owned())),
                            updated_at: now_rfc3339(),
                        },
                    )
                    .await
                    .expect("attempt transition resolves")
                );
            }
            OrchestratorClaimMutation::ReplaceAttempt => {
                let replacement_id = new_uuid_v4();
                let replacement_number = fixture.attempt_number + 1;
                let now = now_rfc3339();
                sqlx::query(
                    "INSERT INTO orchestrator_wake_execution (
                        wake_id, attempt_number, execution_id, state, created_at, updated_at
                     ) VALUES (?, ?, ?, 'reserved', ?, ?)",
                )
                .bind(&fixture.wake_id)
                .bind(replacement_number)
                .bind(replacement_id)
                .bind(&now)
                .bind(&now)
                .execute(fixture.database.pool())
                .await
                .expect("replacement attempt is durable");
                sqlx::query(
                    "UPDATE orchestrator_wake SET attempt_count = ?, current_attempt = ?,
                         version = version + 1, updated_at = ? WHERE id = ?",
                )
                .bind(replacement_number)
                .bind(replacement_number)
                .bind(now)
                .bind(&fixture.wake_id)
                .execute(fixture.database.pool())
                .await
                .expect("wake points to the replacement attempt");
            }
        }

        barrier.wait().await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), &mut start)
            .await
            .expect("provider claim resolves")
            .expect("Start task joins");
        assert!(
            result.is_err(),
            "{mutation:?} must reject before provider Start: {result:?}"
        );
        let execution = ExecutionRepo::get_by_id(&*fixture.database, &fixture.execution_id)
            .await
            .expect("Execution loads")
            .expect("Execution remains present");
        assert_eq!(
            execution.status,
            ExecutionStatus::Failed,
            "{mutation:?}: Start result {result:?}"
        );
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "{mutation:?} must not invoke the harness"
        );
        let attempts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE entity_id = ? AND event_type = 'execution.provider_start_attempted'",
        )
        .bind(&fixture.execution_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("provider-attempt receipt count loads");
        assert_eq!(attempts, 0, "{mutation:?} must leave no attempt receipt");
        let uncertainties: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE entity_id = ? AND event_type = 'execution.provider_start_uncertain'",
        )
        .bind(&fixture.execution_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("uncertain receipt count loads");
        assert_eq!(uncertainties, 0, "{mutation:?} cannot invent uncertainty");
    }

    #[tokio::test]
    async fn multirepo_lifecycle_plan_unsupported_coordination_wake_fails_request_before_attempt() {
        let fixture = provider_start_fixture_with_options(None, false, None, false).await;
        sqlx::query("UPDATE orchestrator_wake SET state = 'failed' WHERE id = ?")
            .bind(&fixture.wake_id)
            .execute(fixture.database.pool())
            .await
            .expect("unrelated setup wake is closed");

        let coordination_service = crate::task_coordination::TaskCoordinationService::new(
            Arc::clone(&fixture.database),
            Arc::new(EventBus::new(16)),
        );
        let task = TaskRepo::get_by_id(&*fixture.database, &fixture.task_id, false)
            .await
            .expect("Task loads")
            .expect("Task exists");
        let coordination =
            TaskCoordinationRepo::get_task_coordination(&*fixture.database, &fixture.task_id)
                .await
                .expect("Task coordination loads")
                .expect("Task coordination exists");
        let authorized = coordination_service
            .authorize(
                &fixture.task_id,
                &fixture.agent_owner_id,
                crate::task_coordination::AuthorizationInput {
                    expected_task_version: task.version,
                    expected_coordination_version: coordination.authorization_version,
                    mode: db::TaskCoordinationMode::Proposal,
                    coordinator_task_role_id: Some(fixture.role_id.clone()),
                    coordinator_actor: Some(ActorRef::Agent(fixture.agent_id.clone())),
                    envelope: None,
                    idempotency_key: "multirepo-plan-wake-authorize".to_owned(),
                },
            )
            .await
            .expect("Codex CLI coordinator is authorized");
        let (request, _) = coordination_service
            .request_turn(
                &fixture.task_id,
                &fixture.agent_owner_id,
                crate::task_coordination::TurnRequestInput {
                    expected_task_version: authorized.task.version,
                    expected_coordination_version: authorized.coordination.authorization_version,
                    brief: crate::task_coordination::CoordinationBrief {
                        objective: "Exercise a pre-attempt coordinator dispatch failure".to_owned(),
                        ..crate::task_coordination::CoordinationBrief::default()
                    },
                    idempotency_key: "multirepo-plan-wake-request".to_owned(),
                },
            )
            .await
            .expect("coordination request is durable");
        let source_event_id: String = sqlx::query_scalar(
            "SELECT id FROM domain_event
             WHERE event_type = 'task.coordination_requested' AND entity_id = ?",
        )
        .bind(&request.id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("coordination request appends its source event");
        let source_event = DomainEventRepo::get_event(&*fixture.database, &source_event_id)
            .await
            .expect("source event loads")
            .expect("source event exists");
        let signal = fixture
            .runtime
            .classify_event(&source_event)
            .await
            .expect("coordination request classifies")
            .expect("coordination request wakes its coordinator");
        assert_eq!(
            fixture
                .runtime
                .admit_signal(&source_event, signal)
                .await
                .expect("coordination wake admits"),
            1
        );
        let wake_id: String = sqlx::query_scalar(
            "SELECT id FROM orchestrator_wake WHERE event_id = ? AND task_id = ?",
        )
        .bind(&source_event.id)
        .bind(&fixture.task_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("coordination request has exactly one wake");
        select_test_agent_executor(&fixture.database, &fixture.agent_id, "claude_code").await;
        let now = now_rfc3339();
        db::DaemonRepo::update_report(
            &*fixture.database,
            db::UpdateDaemonReport {
                id: fixture.daemon_id.clone(),
                detected_clis_json: r#"[{"kind":"codex","availability":"authenticated"},{"kind":"claude_code","availability":"authenticated"}]"#.to_owned(),
                labels_json: None,
                status: db::DaemonStatus::Online,
                last_report_at: now.clone(),
                updated_at: now,
            },
        )
        .await
        .expect("Claude Code capability is advertised for this dispatch test");

        assert!(matches!(
            fixture
                .runtime
                .dispatch_one()
                .await
                .expect("wake dispatch resolves"),
            DispatchOutcome::Retried
        ));

        let failed_request =
            TaskCoordinationRepo::get_task_coordination_request(&*fixture.database, &request.id)
                .await
                .expect("failed request loads")
                .expect("request remains durable");
        assert_eq!(failed_request.state, TaskCoordinationRequestState::Failed);
        assert_eq!(
            failed_request.failure_code.as_deref(),
            Some("coordination.coordinator_harness_unsupported")
        );
        assert!(failed_request
            .failure_message
            .as_deref()
            .is_some_and(|message| message.contains("Codex CLI Agent")));
        let wake = OrchestratorWakeRepo::get_orchestrator_wake(&*fixture.database, &wake_id)
            .await
            .expect("wake loads")
            .expect("wake remains durable");
        assert_eq!(wake.state, OrchestratorWakeState::Failed);
        assert_eq!(
            wake.last_error.as_deref(),
            failed_request.failure_message.as_deref()
        );
        let failure_event: String = sqlx::query_scalar(
            "SELECT payload_json FROM domain_event
             WHERE event_type = 'task.coordination_request_state_changed'
               AND entity_id = ? ORDER BY sequence DESC LIMIT 1",
        )
        .bind(&request.id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("request failure event is emitted");
        let payload: serde_json::Value =
            serde_json::from_str(&failure_event).expect("failure event payload is JSON");
        assert_eq!(
            payload["failure_code"],
            "coordination.coordinator_harness_unsupported"
        );
        let attempts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM orchestrator_wake_execution WHERE wake_id = ?",
        )
        .bind(&wake_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("wake attempt count loads");
        assert_eq!(attempts, 0, "dispatch failed before creating an attempt");
    }

    #[tokio::test]
    async fn pr13_orchestrator_claim_rejects_suspended_membership_after_preflight() {
        assert_orchestrator_provider_claim_rejects_race(
            OrchestratorClaimMutation::SuspendMembership,
        )
        .await;
    }

    #[tokio::test]
    async fn pr20_orchestrator_claim_rejects_project_owner_change_after_preflight() {
        assert_orchestrator_provider_claim_rejects_race(
            OrchestratorClaimMutation::ChangeProjectOwner,
        )
        .await;
    }

    #[tokio::test]
    async fn pr20_cross_account_global_orchestrator_cannot_start_owner_daemon() {
        let fixture = cross_account_provider_start_fixture().await;

        let authority = sqlx::query(
            "SELECT project.owner_id AS project_owner_id,
                        agent.owner_id AS agent_owner_id,
                        daemon.owner_id AS daemon_owner_id,
                        agent.visibility AS agent_visibility,
                        daemon.status AS daemon_status,
                        daemon.detected_clis_json AS detected_clis_json,
                        daemon.machine_id AS daemon_machine_id,
                        daemon.registration_token_hash AS registration_token_hash,
                        agent.daemon_id AS bound_daemon_id
                 FROM project
                 JOIN task ON task.project_id = project.id
                 JOIN agent_current AS agent ON agent.id = ?
                 JOIN daemon ON daemon.id = agent.daemon_id
                 WHERE project.id = ? AND task.id = ?",
        )
        .bind(&fixture.agent_id)
        .bind(&fixture.project_id)
        .bind(&fixture.task_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("cross-account Agent, Project, and daemon authority loads");
        let project_owner_id: Option<String> = authority
            .try_get("project_owner_id")
            .expect("Project owner loads");
        let agent_owner_id: Option<String> = authority
            .try_get("agent_owner_id")
            .expect("Agent owner loads");
        let daemon_owner_id: Option<String> = authority
            .try_get("daemon_owner_id")
            .expect("daemon owner loads");
        let agent_visibility: String = authority
            .try_get("agent_visibility")
            .expect("Agent visibility loads");
        let daemon_status: String = authority
            .try_get("daemon_status")
            .expect("daemon status loads");
        let detected_clis_json: String = authority
            .try_get("detected_clis_json")
            .expect("daemon CLI report loads");
        let daemon_machine_id: String = authority
            .try_get("daemon_machine_id")
            .expect("daemon machine identity loads");
        let registration_token_hash: Option<String> = authority
            .try_get("registration_token_hash")
            .expect("daemon registration token loads");
        let bound_daemon_id: Option<String> = authority
            .try_get("bound_daemon_id")
            .expect("Agent daemon binding loads");
        assert_eq!(
            project_owner_id.as_deref(),
            Some(fixture.foreign_owner_id.as_str())
        );
        assert_eq!(
            agent_owner_id.as_deref(),
            Some(fixture.agent_owner_id.as_str())
        );
        assert_eq!(
            daemon_owner_id.as_deref(),
            Some(fixture.agent_owner_id.as_str())
        );
        assert_eq!(agent_visibility, "global");
        assert_eq!(daemon_status, "online");
        assert!(daemon_machine_id.starts_with("provider-start-"));
        assert_ne!(
            daemon_machine_id,
            crate::embedded_daemon::embedded_machine_id()
        );
        assert!(registration_token_hash.is_some());
        assert_eq!(bound_daemon_id.as_deref(), Some(fixture.daemon_id.as_str()));
        assert!(detected_clis_json.contains("authenticated"));

        let outcome = fixture
            .runtime
            .dispatch_one()
            .await
            .expect("dispatch resolves");
        let provider_calls = fixture
            .provider_calls
            .load(std::sync::atomic::Ordering::SeqCst);
        let (execution_id, attempt_state): (String, String) = sqlx::query_as(
            "SELECT execution_id, state FROM orchestrator_wake_execution
             WHERE wake_id = ? ORDER BY attempt_number DESC LIMIT 1",
        )
        .bind(&fixture.wake_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("cross-account attempt is durably resolved");
        let execution = ExecutionRepo::get_by_id(&*fixture.database, &execution_id)
            .await
            .expect("Execution lookup succeeds");
        assert!(
            matches!(&outcome, DispatchOutcome::Retried)
                && provider_calls == 0
                && execution.is_none(),
            "cross-account global Agent must be denied before provider Start"
        );
        assert_eq!(attempt_state, "reserved");
        let wake_state: String =
            sqlx::query_scalar("SELECT state FROM orchestrator_wake WHERE id = ?")
                .bind(&fixture.wake_id)
                .fetch_one(fixture.database.pool())
                .await
                .expect("rejected wake state loads");
        assert_eq!(wake_state, "failed");
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution_id,
                "execution.provider_start_attempted",
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn pr20_same_account_global_orchestrator_can_start_owner_daemon() {
        let fixture = provider_start_pending_fixture(None, FixedStartOutcome::Accepted).await;

        assert!(matches!(
            fixture
                .runtime
                .dispatch_one()
                .await
                .expect("dispatch resolves"),
            DispatchOutcome::Dispatched
        ));

        let (execution, _, _) = dispatched_provider_start(&fixture).await;
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_attempted",
            )
            .await,
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_accepted",
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn pr13_orchestrator_claim_rejects_changed_task_role_policy_after_preflight() {
        assert_orchestrator_provider_claim_rejects_race(
            OrchestratorClaimMutation::ChangeTaskRolePolicy,
        )
        .await;
    }

    #[tokio::test]
    async fn pr13_orchestrator_claim_rejects_revoked_wake_after_preflight() {
        assert_orchestrator_provider_claim_rejects_race(OrchestratorClaimMutation::FailWake).await;
    }

    #[tokio::test]
    async fn pr13_orchestrator_claim_rejects_expired_wake_lease_after_preflight() {
        assert_orchestrator_provider_claim_rejects_race(OrchestratorClaimMutation::ExpireWakeLease)
            .await;
    }

    #[tokio::test]
    async fn pr13_orchestrator_claim_rejects_stale_attempt_after_preflight() {
        assert_orchestrator_provider_claim_rejects_race(OrchestratorClaimMutation::FailAttempt)
            .await;
    }

    #[tokio::test]
    async fn pr13_orchestrator_claim_rejects_replaced_attempt_after_preflight() {
        assert_orchestrator_provider_claim_rejects_race(OrchestratorClaimMutation::ReplaceAttempt)
            .await;
    }

    #[tokio::test]
    async fn pr13_concurrent_orchestrator_claims_send_one_start() {
        let barrier = Arc::new(tokio::sync::Barrier::new(3));
        let fixture = provider_start_fixture(Some(Arc::clone(&barrier))).await;
        let first_service = Arc::clone(&fixture.service);
        let first_id = fixture.execution_id.clone();
        let first = tokio::spawn(async move { first_service.start_execution(first_id).await });
        let second_service = Arc::clone(&fixture.service);
        let second_id = fixture.execution_id.clone();
        let second = tokio::spawn(async move { second_service.start_execution(second_id).await });
        tokio::time::timeout(std::time::Duration::from_secs(20), barrier.wait())
            .await
            .expect("both Starts reach preclaim barrier");
        tokio::time::timeout(std::time::Duration::from_secs(20), barrier.wait())
            .await
            .expect("both Starts release toward the claim");
        let (first_result, second_result) =
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                (
                    first.await.expect("first joins"),
                    second.await.expect("second joins"),
                )
            })
            .await
            .expect("both Starts resolve");
        assert!(first_result.is_ok() || second_result.is_ok());
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            fixture.provider_started.notified(),
        )
        .await
        .expect("claimed Start invokes the harness");
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        let attempts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE entity_id = ? AND event_type = 'execution.provider_start_attempted'",
        )
        .bind(&fixture.execution_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("provider-attempt receipt count loads");
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn pr13_orchestrator_uncertain_start_receipt_is_never_replayed() {
        use db::DomainEventRepo;

        let fixture = provider_start_fixture(None).await;
        let execution = ExecutionRepo::get_by_id(&*fixture.database, &fixture.execution_id)
            .await
            .expect("Execution loads")
            .expect("Execution exists");
        let actor = execution.actor_ref().expect("Agent Actor is exact");
        DomainEventRepo::append_event(
            &*fixture.database,
            db::CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "execution.provider_start_attempted".to_owned(),
                entity_type: "execution".to_owned(),
                entity_id: execution.id.clone(),
                actor_type: actor.kind().to_string(),
                actor_id: Some(actor.id().to_owned()),
                scope_type: "task".to_owned(),
                scope_id: execution.task_id.clone(),
                correlation_id: execution.id.clone(),
                causation_id: execution.parent_execution_id.clone(),
                causation_depth: i64::from(execution.parent_execution_id.is_some()),
                dedupe_key: Some(format!(
                    "execution.provider_start_attempted:{}",
                    execution.id
                )),
                payload_json: json!({
                    "execution_id": execution.id,
                    "task_id": execution.task_id,
                    "agent_id": execution.agent_id,
                    "outcome": "attempted",
                })
                .to_string(),
                created_at: now_rfc3339(),
            },
        )
        .await
        .expect("uncertain external attempt receipt persists");

        let result = fixture
            .service
            .start_execution(fixture.execution_id.clone())
            .await;
        assert!(matches!(
            result,
            Err(crate::ServiceError::ExecutionStartUncertain { .. })
        ));
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an existing uncertain attempt cannot call the provider again"
        );
        let attempts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE entity_id = ? AND event_type = 'execution.provider_start_attempted'",
        )
        .bind(&fixture.execution_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("attempt count loads");
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn pr13_cancelled_task_before_provider_claim_has_no_external_attempt() {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let fixture =
            provider_start_pending_fixture(Some(Arc::clone(&barrier)), FixedStartOutcome::Accepted)
                .await;
        let runtime = fixture.runtime.clone();
        let mut dispatch = tokio::spawn(async move { runtime.dispatch_one().await });
        tokio::time::timeout(std::time::Duration::from_secs(20), barrier.wait())
            .await
            .expect("Start reaches the deterministic preclaim barrier");

        let task = TaskRepo::get_by_id(&*fixture.database, &fixture.task_id, false)
            .await
            .expect("Task loads")
            .expect("Task exists");
        crate::task_lifecycle::TaskLifecycleService::new(
            Arc::clone(&fixture.database),
            Arc::new(EventBus::new(8)),
        )
        .transition(crate::task_lifecycle::TransitionLifecycleInput {
            task_id: fixture.task_id.clone(),
            expected_task_version: task.version,
            to_state: db::TaskLifecycleState::Cancelled,
            cause: crate::task_lifecycle::LifecycleCause::System(
                api_types::SystemComponent::CancelTask,
            ),
            reason_kind: None,
            reason_ref: None,
            idempotency_key: "pr13-orchestrator-cancel-before-claim".to_owned(),
        })
        .await
        .expect("Task cancellation commits before provider claim");

        barrier.wait().await;
        assert!(matches!(
            tokio::time::timeout(std::time::Duration::from_secs(20), &mut dispatch)
                .await
                .expect("dispatch resolves")
                .expect("dispatch task joins"),
            Ok(DispatchOutcome::Retried)
        ));
        let (execution, attempt, wake) = dispatched_provider_start(&fixture).await;
        assert_eq!(execution.status, ExecutionStatus::Cancelled);
        assert_eq!(attempt.state, "failed");
        assert_eq!(wake.state, OrchestratorWakeState::Failed);
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_attempted",
            )
            .await,
            0
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_uncertain",
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn pr13_loss_of_authority_without_claim_fails_without_uncertainty() {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let fixture =
            provider_start_pending_fixture(Some(Arc::clone(&barrier)), FixedStartOutcome::Accepted)
                .await;
        let runtime = fixture.runtime.clone();
        let mut dispatch = tokio::spawn(async move { runtime.dispatch_one().await });
        tokio::time::timeout(std::time::Duration::from_secs(20), barrier.wait())
            .await
            .expect("Start reaches the deterministic preclaim barrier");
        let membership = RoleMembershipRepo::get(&*fixture.database, &fixture.membership_id)
            .await
            .expect("membership loads")
            .expect("membership exists");
        RoleMembershipRepo::update(
            &*fixture.database,
            db::UpdateRoleMembership {
                id: membership.id,
                expected_version: membership.version,
                status: RoleMembershipStatus::Suspended,
                updated_at: now_rfc3339(),
                ended_at: None,
            },
        )
        .await
        .expect("membership is revoked before provider claim");
        barrier.wait().await;

        assert!(matches!(
            tokio::time::timeout(std::time::Duration::from_secs(20), &mut dispatch)
                .await
                .expect("dispatch resolves")
                .expect("dispatch task joins"),
            Ok(DispatchOutcome::Retried)
        ));
        let (execution, attempt, wake) = dispatched_provider_start(&fixture).await;
        assert_eq!(execution.status, ExecutionStatus::Failed);
        assert_eq!(attempt.state, "failed");
        assert_eq!(wake.state, OrchestratorWakeState::Failed);
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_attempted",
            )
            .await,
            0
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_uncertain",
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn pr13_provider_rejected_start_is_durably_failed() {
        let fixture = provider_start_pending_fixture(None, FixedStartOutcome::Rejected).await;
        assert!(matches!(
            fixture
                .runtime
                .dispatch_one()
                .await
                .expect("dispatch resolves"),
            DispatchOutcome::Retried
        ));
        let (execution, attempt, wake) = dispatched_provider_start(&fixture).await;
        assert_eq!(execution.status, ExecutionStatus::Failed);
        assert_eq!(attempt.state, "failed");
        assert_eq!(wake.state, OrchestratorWakeState::Failed);
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_attempted",
            )
            .await,
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_rejected",
            )
            .await,
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_uncertain",
            )
            .await,
            0
        );
        assert_eq!(
            fixture
                .runtime
                .dispatch_one()
                .await
                .expect("failed wake is not selected for another automatic attempt"),
            DispatchOutcome::Idle
        );
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "durable rejection is never automatically replayed"
        );
    }

    #[tokio::test]
    async fn pr13_provider_acceptance_requires_coherent_durable_receipts() {
        let fixture = provider_start_pending_fixture(None, FixedStartOutcome::Accepted).await;
        assert!(matches!(
            fixture
                .runtime
                .dispatch_one()
                .await
                .expect("dispatch resolves"),
            DispatchOutcome::Dispatched
        ));
        let (execution, attempt, wake) = dispatched_provider_start(&fixture).await;
        assert_eq!(execution.status, ExecutionStatus::Running);
        assert_eq!(attempt.state, "running");
        assert_eq!(wake.state, OrchestratorWakeState::Running);
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_attempted",
            )
            .await,
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_accepted",
            )
            .await,
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_uncertain",
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn pr13_uncertain_provider_start_preserves_running_execution_without_replay() {
        let fixture = provider_start_pending_fixture(None, FixedStartOutcome::Uncertain).await;
        assert!(matches!(
            fixture
                .runtime
                .dispatch_one()
                .await
                .expect("dispatch resolves"),
            DispatchOutcome::Retried
        ));
        let (execution, attempt, wake) = dispatched_provider_start(&fixture).await;
        assert_eq!(execution.status, ExecutionStatus::Running);
        assert_eq!(attempt.state, "uncertain");
        assert_eq!(wake.state, OrchestratorWakeState::Uncertain);
        assert_eq!(
            fixture
                .provider_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_attempted",
            )
            .await,
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_uncertain",
            )
            .await,
            1
        );
        assert_eq!(
            provider_start_receipt_count(
                &fixture.database,
                &execution.id,
                "execution.provider_start_accepted",
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn pr6_durable_scan_leaves_human_orchestrator_pending_without_harness() {
        use db::{
            CreateProject, CreateRoleMembership, CreateTask, CreateTaskRole, DomainEventRepo,
            ProjectRepo, RoleMembershipRepo, TaskRepo, TaskRoleRepo, User, UserRepo,
        };

        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations(&pool).await.expect("schema migrates");
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(8));
        let now = now_rfc3339();
        let human_id = new_uuid_v4();
        UserRepo::create_user(
            &*database,
            &User {
                id: human_id.clone(),
                email: format!("{human_id}@example.test"),
                password_hash: "test-only".to_owned(),
                display_name: Some("Human orchestrator".to_owned()),
                is_admin: false,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("real Human Actor exists");
        let project_id = new_uuid_v4();
        ProjectRepo::create(
            &*database,
            CreateProject {
                id: project_id.clone(),
                name: "PR6 Human wake".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: Some(human_id.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("project creates");
        let task_id = new_uuid_v4();
        TaskRepo::create(
            &*database,
            CreateTask {
                repositories: Vec::new(),
                id: task_id.clone(),
                project_id,
                repo_id: None,
                parent_task_id: None,
                title: "Handle a durable orchestration wake".to_owned(),
                description: None,
                lifecycle_state: db::TaskLifecycleState::Ready,
                is_automation: false,
                priority: 0,
                subtask_order: None,
                merge_config: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("task creates");
        let task_role_id = new_uuid_v4();
        TaskRoleRepo::create(
            &*database,
            CreateTaskRole {
                id: task_role_id.clone(),
                task_id: task_id.clone(),
                role: "orchestrator".to_owned(),
                coordination_mode: Some(CoordinationMode::Collaborative),
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("canonical TaskRole creates");
        grant_test_orchestration_capability(&database, &task_role_id).await;
        RoleMembershipRepo::add(
            &*database,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id,
                actor_kind: ActorKind::Human,
                actor_id: human_id,
                status: RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Human membership activates");
        let existing_sequence: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM domain_event")
                .fetch_one(database.pool())
                .await
                .expect("current durable event sequence is queryable");
        sqlx::query(
            "INSERT INTO event_consumer_cursor (consumer_name, last_sequence, version, updated_at)
             VALUES ('task-orchestrator-wakes', ?, 1, ?)
             ON CONFLICT(consumer_name) DO UPDATE SET
                 last_sequence = excluded.last_sequence,
                 version = event_consumer_cursor.version + 1,
                 updated_at = excluded.updated_at",
        )
        .bind(existing_sequence)
        .bind(now_rfc3339())
        .execute(database.pool())
        .await
        .expect("test starts its consumer at the durable backlog boundary");
        let event = DomainEventRepo::append_event(
            &*database,
            db::CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "task.transitioned".to_owned(),
                entity_type: "task".to_owned(),
                entity_id: task_id.clone(),
                actor_type: "system".to_owned(),
                actor_id: None,
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: None,
                payload_json: "{}".to_owned(),
                created_at: now,
            },
        )
        .await
        .expect("durable event appends without a bus publication");
        let task_service = Arc::new(TaskService::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
        ));
        let runtime = OrchestratorRuntime::new(Arc::clone(&database), event_bus, task_service);

        let outcome = runtime
            .run_once(10)
            .await
            .expect("durable event is processed");
        assert_eq!(outcome.processed_events, 1);
        assert_eq!(outcome.admitted_wakes, 1);
        assert_eq!(outcome.dispatched_wakes, 1);
        let state: String = sqlx::query_scalar(
            "SELECT state FROM orchestrator_wake WHERE event_id = ? AND task_id = ?",
        )
        .bind(&event.id)
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("Human obligation is durable");
        assert_eq!(state, "awaiting_human");
        let executions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM execution WHERE task_id = ?")
                .bind(&task_id)
                .fetch_one(database.pool())
                .await
                .expect("Execution count is queryable");
        let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM harness_session")
            .fetch_one(database.pool())
            .await
            .expect("HarnessSession count is queryable");
        assert_eq!(executions, 0);
        assert_eq!(sessions, 0);
    }

    #[tokio::test]
    async fn availability_worker_failures_never_wake_coordinator_or_replay_queued_turns() {
        use db::{CreateExecution, ExecutionRepo};

        let pool = db::create_sqlite_pool("sqlite::memory:").await.unwrap();
        db::run_migrations(&pool).await.unwrap();
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(16));
        let owner = test_user(&database, "Availability routing owner").await;
        let project = test_project(&database, &owner).await;
        let task = test_task(&database, &project, "Availability is not cognitive work").await;
        let role = test_orchestrator_role(
            &database,
            &task,
            Some(CoordinationMode::Collaborative),
            "{}",
        )
        .await;
        test_membership(&database, &role, &owner, RoleMembershipStatus::Active).await;
        let service = Arc::new(TaskService::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
        ));
        let runtime = OrchestratorRuntime::new(Arc::clone(&database), event_bus, service);
        let mut legacy_event = None;
        let mut worker_count = 0;
        // All harnesses supply the same trusted routing disposition. Neither
        // their name nor future/due/missing/malformed deadlines justify a new
        // cognitive turn from an availability failure.
        for harness in [
            "codex",
            "claude-code",
            "opencode",
            "cursor",
            "ordinary-worker",
        ] {
            let unavailable = harness != "ordinary-worker";
            for retry_at in [
                json!("2099-01-01T00:00:00Z"),
                json!("2020-01-01T00:00:00Z"),
                Value::Null,
                json!("invalid-deadline"),
            ] {
                let now = now_rfc3339();
                let id = new_uuid_v4();
                ExecutionRepo::create(
                    &*database,
                    CreateExecution {
                        id: id.clone(),
                        task_id: task.clone(),
                        agent_id: None,
                        actor_ref: Some(ActorRef::Human(owner.clone())),
                        role: "implementer".to_owned(),
                        status: ExecutionStatus::Failed,
                        stop_reason: None,
                        stopped_by: None,
                        resume_policy: None,
                        stopped_at: None,
                        parent_execution_id: None,
                        harness_session_id: None,
                        agent_message_id: None,
                        last_activity_at: None,
                        summary: None,
                        logs_path: None,
                        before_sha: None,
                        after_sha: None,
                        error: Some(if unavailable {
                            "ordinary-looking failure message".to_owned()
                        } else {
                            "usage exhausted; cooldown 900s".to_owned()
                        }),
                        executor_config_snapshot_json: Some(
                            json!({
                                "executor_type": harness,
                                "routing": {"disposition": {
                                    "failure_class": if unavailable {
                                        "executor_unavailable"
                                    } else {
                                        "task_failed"
                                    },
                                    "retry_at": retry_at
                                }}
                            })
                            .to_string(),
                        ),
                        workspace_id: None,
                        created_at: now.clone(),
                        updated_at: now.clone(),
                    },
                )
                .await
                .unwrap();
                let event = DomainEventRepo::append_event(
                    &*database,
                    db::CreateDomainEvent {
                        id: new_uuid_v4(),
                        event_type: "execution.failed".to_owned(),
                        entity_type: "execution".to_owned(),
                        entity_id: id,
                        actor_type: "system".to_owned(),
                        actor_id: None,
                        scope_type: "task".to_owned(),
                        scope_id: task.clone(),
                        correlation_id: new_uuid_v4(),
                        causation_id: None,
                        causation_depth: 0,
                        dedupe_key: None,
                        payload_json: "{}".to_owned(),
                        created_at: now,
                    },
                )
                .await
                .unwrap();
                if unavailable {
                    assert!(runtime.classify_event(&event).await.unwrap().is_none());
                    legacy_event.get_or_insert(event);
                } else {
                    assert!(runtime.classify_event(&event).await.unwrap().is_some());
                }
                worker_count += 1;
            }
        }
        let admitted: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orchestrator_wake")
            .fetch_one(database.pool())
            .await
            .unwrap();
        assert_eq!(admitted, 0);
        let event = legacy_event.unwrap();
        // Model the stale queue produced by an older runtime. Admission and
        // event delivery can race an upgrade, so dispatch must reclassify too.
        assert_eq!(
            runtime
                .admit_signal(
                    &event,
                    WakeSignal {
                        work_unit_id: None,
                        target: WakeTarget::Task
                    },
                )
                .await
                .unwrap(),
            1
        );
        assert!(matches!(
            runtime.dispatch_one().await.unwrap(),
            DispatchOutcome::Retried
        ));
        let wake_state: String =
            sqlx::query_scalar("SELECT state FROM orchestrator_wake WHERE event_id = ?")
                .bind(&event.id)
                .fetch_one(database.pool())
                .await
                .unwrap();
        assert_eq!(wake_state, "failed");
        let attempts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orchestrator_wake_execution")
            .fetch_one(database.pool())
            .await
            .unwrap();
        let executions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM execution WHERE task_id = ?")
                .bind(&task)
                .fetch_one(database.pool())
                .await
                .unwrap();
        let charges: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM task_orchestration_turn_receipt")
                .fetch_one(database.pool())
                .await
                .unwrap();
        assert_eq!(attempts, 0);
        assert_eq!(executions, worker_count);
        assert_eq!(charges, 0);
        assert!(runtime.classify_event(&event).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn exact_failure_has_one_wake_after_retry_lifecycle_effect() {
        use db::{
            CreateDomainEvent, CreateExecution, DomainEventRepo, ExecutionRepo, ExecutionStatus,
        };

        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations(&pool).await.expect("schema migrates");
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(16));
        let human_id = test_user(&database, "Retry Orchestrator").await;
        let project_id = test_project(&database, &human_id).await;
        // `todo` maps to aggregate `ready`; applying the exact retry receipt
        // must move it to `active` before its Orchestrator wake is consumed.
        let task_id = test_task(&database, &project_id, "Retry wake deduplication").await;
        let role_id = test_orchestrator_role(
            &database,
            &task_id,
            Some(CoordinationMode::Collaborative),
            "{}",
        )
        .await;
        test_membership(&database, &role_id, &human_id, RoleMembershipStatus::Active).await;
        set_orchestrator_cursor_to_head(&database).await;

        let now = now_rfc3339();
        let execution_id = new_uuid_v4();
        ExecutionRepo::create(
            &*database,
            CreateExecution {
                id: execution_id.clone(),
                task_id: task_id.clone(),
                agent_id: None,
                actor_ref: Some(ActorRef::Human(human_id.clone())),
                role: "implementer".to_owned(),
                status: ExecutionStatus::Failed,
                stop_reason: Some(db::StopReason::ExecutorFailed),
                stopped_by: Some(format!("human:{human_id}")),
                resume_policy: None,
                stopped_at: Some(now.clone()),
                parent_execution_id: None,
                harness_session_id: None,
                agent_message_id: None,
                last_activity_at: None,
                summary: None,
                logs_path: None,
                before_sha: None,
                after_sha: None,
                error: Some("deterministic test failure".to_owned()),
                executor_config_snapshot_json: Some("{}".to_owned()),
                workspace_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("exact failed Execution creates");
        let source = DomainEventRepo::append_event(
            &*database,
            CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "execution.failed".to_owned(),
                entity_type: "execution".to_owned(),
                entity_id: execution_id.clone(),
                actor_type: "human".to_owned(),
                actor_id: Some(human_id.clone()),
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: execution_id.clone(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: Some(format!("test:execution-failed:{execution_id}")),
                payload_json: json!({"execution_id": execution_id, "task_id": task_id}).to_string(),
                created_at: now,
            },
        )
        .await
        .expect("exact failure event appends");
        let (_gate, _) =
            crate::gate_engine::GateEngine::new(Arc::clone(&database), Arc::clone(&event_bus))
                .create_gate_with_initial_policy(
                    &task_id,
                    "merge_readiness",
                    db::GateScopeKind::Task,
                    &task_id,
                    crate::gate_engine::GatePolicyDocument {
                        schema_version: 1,
                        scope_requirement: None,
                        review: None,
                        validations: vec![crate::gate_engine::ValidationRequirement {
                            validation_run_id: "missing-validation".to_owned(),
                            evidence_id: "missing-evidence".to_owned(),
                            evidence_digest: "a".repeat(64),
                            check_identity: "cargo test".to_owned(),
                            config_digest: "b".repeat(64),
                            workspace_id: "exact-workspace".to_owned(),
                            commit_sha: "c".repeat(40),
                            workspace_snapshot_digest: "d".repeat(64),
                            required_outcome: db::ValidationRunStatus::Passed,
                        }],
                        decisions: Vec::new(),
                        work_units: Vec::new(),
                    },
                )
                .await
                .expect("active Gate for the failed Execution");
        let gate_engine =
            crate::gate_engine::GateEngine::new(Arc::clone(&database), Arc::clone(&event_bus));
        assert_eq!(
            gate_engine
                .process_domain_event(&source)
                .await
                .expect("source failure deterministically reevaluates its Gate"),
            1
        );
        let gate_event_id: String = sqlx::query_scalar(
            "SELECT id FROM domain_event
             WHERE event_type = 'gate.evaluated' AND entity_type = 'gate_evaluation'
               AND scope_id = ? AND causation_id = ?",
        )
        .bind(&task_id)
        .bind(&source.id)
        .fetch_one(database.pool())
        .await
        .expect("GateEvaluation event caused by the source failure");
        let gate_event = DomainEventRepo::get_event(&*database, &gate_event_id)
            .await
            .expect("GateEvaluation event lookup succeeds")
            .expect("GateEvaluation event exists");
        let task_service = Arc::new(TaskService::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
        ));
        let runtime =
            OrchestratorRuntime::new(Arc::clone(&database), Arc::clone(&event_bus), task_service);

        assert_eq!(
            crate::task_failure_retry::TaskFailureRetryService::new(
                Arc::clone(&database),
                Arc::clone(&event_bus),
            )
            .process_domain_event(&source)
            .await
            .expect("one exact retry receipt is consumed"),
            1
        );
        let receipt_event_id: String = sqlx::query_scalar(
            "SELECT receipt_event_id FROM task_failure_retry_receipt
             WHERE task_id = ? AND failure_kind = 'execution_failed' AND failure_ref = ?",
        )
        .bind(&task_id)
        .bind(&execution_id)
        .fetch_one(database.pool())
        .await
        .expect("exact retry event is durable");
        let receipt_event = DomainEventRepo::get_event(&*database, &receipt_event_id)
            .await
            .expect("retry event lookup succeeds")
            .expect("retry event exists");

        assert_eq!(
            TaskRepo::get_by_id(&*database, &task_id, false)
                .await
                .expect("Task query succeeds")
                .expect("Task exists")
                .lifecycle_state,
            db::TaskLifecycleState::Active,
            "the retry's own lifecycle transition must not invalidate its wake"
        );
        assert!(
            crate::task_failure_retry::TaskFailureRetryService::is_rework_request_event(
                &database,
                &receipt_event,
            )
            .await
            .expect("retry receipt is checked")
        );
        assert!(runtime
            .classify_event(&source)
            .await
            .expect("source event classification succeeds")
            .is_none());
        assert!(runtime
            .classify_event(&gate_event)
            .await
            .expect("derived GateEvaluation classification succeeds")
            .is_none());
        let Some(signal) = runtime
            .classify_event(&receipt_event)
            .await
            .expect("rework event classification succeeds")
        else {
            panic!("the exact rework event must be the single Orchestrator wake");
        };
        assert!(matches!(signal.target, WakeTarget::Task));
        assert_eq!(
            runtime
                .admit_signal(&receipt_event, signal)
                .await
                .expect("one exact wake is admitted"),
            1
        );
        let wake_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM orchestrator_wake WHERE task_id = ?")
                .bind(&task_id)
                .fetch_one(database.pool())
                .await
                .expect("wake count loads");
        assert_eq!(wake_count, 1);
    }

    #[tokio::test]
    async fn pr6_new_task_member_activation_is_durable_without_eventbus_authority() {
        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations(&pool).await.expect("schema migrates");
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(8));
        let human_id = test_user(&database, "Bootstrap Human").await;
        let project_id = test_project(&database, &human_id).await;
        let task_id = test_task(&database, &project_id, "New task with orchestrator").await;
        let task_created_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE event_type = 'task.created' AND entity_type = 'task' AND entity_id = ?",
        )
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("Task creation has a durable source event");
        assert_eq!(task_created_events, 1);
        let role_id = test_orchestrator_role(
            &database,
            &task_id,
            Some(CoordinationMode::Collaborative),
            "{}",
        )
        .await;
        let membership_id = test_membership(
            &database,
            &role_id,
            &human_id,
            RoleMembershipStatus::Suspended,
        )
        .await;
        set_orchestrator_cursor_to_head(&database).await;

        let task_service = Arc::new(TaskService::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
        ));
        let runtime = OrchestratorRuntime::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
            Arc::clone(&task_service),
        );

        let inactive = runtime
            .run_once(10)
            .await
            .expect("inactive state reconciles");
        assert_eq!(inactive.processed_events, 0);
        let wake_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM orchestrator_wake WHERE task_id = ?")
                .bind(&task_id)
                .fetch_one(database.pool())
                .await
                .expect("wake count loads");
        assert_eq!(wake_count, 0, "suspended membership is not eligible");

        task_service
            .update_task_role_member(&task_id, &membership_id, 1, RoleMembershipStatus::Active)
            .await
            .expect("membership activates through the TaskService writer");
        let membership_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE event_type = 'orchestrator.membership_changed' AND scope_id = ?",
        )
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("activation is recorded in the durable ledger");
        assert_eq!(membership_events, 1);
        let activated = runtime
            .run_once(10)
            .await
            .expect("durable membership event is processed without a bus hint");
        // Membership activation emits its Orchestrator wake fact and the
        // separate Gate re-evaluation fact in one membership transaction.
        assert_eq!(activated.claimed_events, 2);
        assert_eq!(activated.admitted_wakes, 1);
        assert_eq!(activated.dispatched_wakes, 1);

        let states: Vec<String> = sqlx::query_scalar(
            "SELECT state FROM orchestrator_wake WHERE task_id = ? AND task_role_id = ?",
        )
        .bind(&task_id)
        .bind(&role_id)
        .fetch_all(database.pool())
        .await
        .expect("Human obligation is durable");
        assert_eq!(states, ["awaiting_human"]);
        let execution_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM execution WHERE task_id = ? AND role = 'orchestrator'",
        )
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("Execution count loads");
        assert_eq!(
            execution_count, 0,
            "Human wake creates no Harness Execution"
        );

        let new_task_id = test_task(
            &database,
            &project_id,
            "Task created with an eligible member",
        )
        .await;
        let new_role_id = test_orchestrator_role(
            &database,
            &new_task_id,
            Some(CoordinationMode::Collaborative),
            "{}",
        )
        .await;
        test_membership(
            &database,
            &new_role_id,
            &human_id,
            RoleMembershipStatus::Active,
        )
        .await;
        let new_task = runtime
            .run_once(10)
            .await
            .expect("new Task activation is found by the durable scan");
        // Task creation, explicit capability configuration, the membership
        // Gate role-revision fact, and bootstrap are separate durable records.
        assert_eq!(new_task.processed_events, 4);
        assert_eq!(new_task.admitted_wakes, 1);
        assert_eq!(new_task.dispatched_wakes, 1);
        let new_task_wake: String = sqlx::query_scalar(
            "SELECT state FROM orchestrator_wake WHERE task_id = ? AND task_role_id = ?",
        )
        .bind(&new_task_id)
        .bind(&new_role_id)
        .fetch_one(database.pool())
        .await
        .expect("new Task has one durable Human obligation");
        assert_eq!(new_task_wake, "awaiting_human");
    }

    #[tokio::test]
    async fn pr6_repeated_task_block_metadata_changes_are_durable() {
        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations(&pool).await.expect("schema migrates");
        let database = Arc::new(db::SqliteDb::new(pool));
        let human_id = test_user(&database, "Blocked Task Human").await;
        let project_id = test_project(&database, &human_id).await;
        let task_id = test_task(&database, &project_id, "Repeated block reason").await;

        for reason in ["first", "second", "second"] {
            sqlx::query(
                "UPDATE task SET blocked_json = ?, version = version + 1,
                                  updated_at = ? WHERE id = ?",
            )
            .bind(json!({ "reason": reason }).to_string())
            .bind(now_rfc3339())
            .bind(&task_id)
            .execute(database.pool())
            .await
            .expect("Task block metadata updates");
        }

        let event_types: Vec<String> = sqlx::query_scalar(
            "SELECT event_type FROM domain_event
             WHERE event_type IN ('task.blocked', 'task.unblocked', 'task.failed')
               AND entity_id = ? ORDER BY sequence",
        )
        .bind(&task_id)
        .fetch_all(database.pool())
        .await
        .expect("Task state signals are durable");
        assert_eq!(event_types, ["task.blocked", "task.blocked"]);
    }

    #[tokio::test]
    async fn pr6_task_role_policy_change_after_admission_fails_the_old_wake() {
        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations(&pool).await.expect("schema migrates");
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(8));
        let human_id = test_user(&database, "Policy snapshot Human").await;
        let project_id = test_project(&database, &human_id).await;
        let task_id = test_task(&database, &project_id, "Policy snapshot task").await;
        let role_id = test_orchestrator_role(
            &database,
            &task_id,
            Some(CoordinationMode::Collaborative),
            "{}",
        )
        .await;
        test_membership(&database, &role_id, &human_id, RoleMembershipStatus::Active).await;
        let role_version = test_task_role_version(&database, &role_id).await;
        let unchanged_role = TaskRoleRepo::update(
            &*database,
            db::UpdateTaskRole {
                id: role_id.clone(),
                expected_version: role_version,
                coordination_mode: Some(Some(CoordinationMode::Collaborative)),
                policy_json: Some("{}".to_owned()),
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("a semantically unchanged policy update is accepted");
        assert_eq!(unchanged_role.version, role_version);
        let unchanged_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE event_type = 'orchestrator.task_role_changed' AND entity_id = ?",
        )
        .bind(&role_id)
        .fetch_one(database.pool())
        .await
        .expect("no-op policy event count loads");
        assert_eq!(unchanged_events, 0, "no-op updates do not invalidate wakes");
        let event = DomainEventRepo::append_event(
            &*database,
            db::CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "task.transitioned".to_owned(),
                entity_type: "task".to_owned(),
                entity_id: task_id.clone(),
                actor_type: "system".to_owned(),
                actor_id: None,
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: None,
                payload_json: "{}".to_owned(),
                created_at: now_rfc3339(),
            },
        )
        .await
        .expect("durable source event appends");
        let task_service = Arc::new(TaskService::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
        ));
        let runtime = OrchestratorRuntime::new(Arc::clone(&database), event_bus, task_service);
        assert_eq!(
            runtime
                .admit_signal(
                    &event,
                    WakeSignal {
                        work_unit_id: None,
                        target: WakeTarget::Task,
                    },
                )
                .await
                .expect("wake admission captures TaskRole policy"),
            1
        );

        TaskRoleRepo::update(
            &*database,
            db::UpdateTaskRole {
                id: role_id.clone(),
                expected_version: test_task_role_version(&database, &role_id).await,
                coordination_mode: None,
                policy_json: Some(r#"{"automatic_orchestration":false}"#.to_owned()),
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("TaskRole policy changes after admission");
        let policy_change_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE event_type = 'orchestrator.task_role_changed' AND entity_id = ?",
        )
        .bind(&role_id)
        .fetch_one(database.pool())
        .await
        .expect("policy change has a durable event");
        assert_eq!(policy_change_events, 1);

        assert!(matches!(
            runtime
                .dispatch_one()
                .await
                .expect("wake dispatch resolves"),
            DispatchOutcome::Retried
        ));
        let (state, last_error): (String, Option<String>) =
            sqlx::query_as("SELECT state, last_error FROM orchestrator_wake WHERE task_id = ?")
                .bind(&task_id)
                .fetch_one(database.pool())
                .await
                .expect("stale wake failure is durable");
        assert_eq!(state, "failed");
        assert!(last_error
            .as_deref()
            .is_some_and(|error| error.contains("TaskRole version or policy changed")));
        let executions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM execution WHERE task_id = ? AND role = 'orchestrator'",
        )
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("dispatch did not create an Execution");
        assert_eq!(executions, 0);
    }

    pub(super) struct Pr6CompletedExecutionFixture {
        pub(super) database: Arc<db::SqliteDb>,
        pub(super) event_bus: Arc<EventBus>,
        pub(super) runtime: OrchestratorRuntime,
        pub(super) wake: db::OrchestratorWake,
        pub(super) execution: db::Execution,
        pub(super) task_id: String,
        pub(super) task_role_id: String,
        pub(super) terminal_event: db::DomainEvent,
    }

    pub(super) async fn completed_pr6_execution_fixture(
        actions: Vec<OrchestratorAction>,
    ) -> Pr6CompletedExecutionFixture {
        use db::{
            AgentStatus, CreateAgent, CreateDomainEvent, CreateExecution, CreateRoleMembership,
            DaemonRepo, DaemonStatus, DomainEventRepo, ExecutionRepo, ExecutionStatus,
            OrchestratorWakeRepo, RoleMembershipRepo, UpdateDaemonReport, UpdateExecution,
            UpsertDaemon,
        };

        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations(&pool).await.expect("schema migrates");
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(8));
        let human_id = test_admin_user(&database, "Action receipt fixture owner").await;
        let project_id = test_project(&database, &human_id).await;
        let task_id = test_task(&database, &project_id, "Action receipt fixture").await;
        let actor_id = new_uuid_v4();
        let now = now_rfc3339();
        let daemon_id = new_uuid_v4();
        DaemonRepo::upsert_by_machine_id(
            &*database,
            UpsertDaemon {
                id: daemon_id.clone(),
                machine_id: crate::embedded_daemon::embedded_machine_id(),
                hostname: "pr6-action-receipt-fixture".to_owned(),
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                agent_version: None,
                labels_json: "{}".to_owned(),
                status: DaemonStatus::Online,
                registration_token_hash: None,
                owner_id: Some(human_id.clone()),
                visibility: "global".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("administrator-owned embedded daemon creates");
        DaemonRepo::update_report(
            &*database,
            UpdateDaemonReport {
                id: daemon_id.clone(),
                detected_clis_json: r#"[{"kind":"codex","availability":"authenticated"}]"#
                    .to_owned(),
                labels_json: None,
                status: DaemonStatus::Online,
                last_report_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("fixture daemon reports authenticated Codex");
        db::AgentRepo::create(
            &*database,
            CreateAgent {
                id: actor_id.clone(),
                name: "PR6 action receipt Agent".to_owned(),
                description: None,
                executor_type: "codex".to_owned(),
                model: None,
                reasoning_effort: None,
                permission_policy: None,
                prompt_template: None,
                capabilities_json: "[]".to_owned(),
                config_json: "{}".to_owned(),
                credential_ref: None,
                daemon_id: Some(daemon_id.clone()),
                max_concurrent_tasks: 1,
                heartbeat_interval_seconds: 30,
                max_missed_heartbeats: 3,
                status: AgentStatus::Idle,
                last_heartbeat_at: None,
                is_default: false,
                paused: false,
                owner_id: Some(human_id.clone()),
                visibility: "global".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Agent Actor creates");
        let task_role_id = test_orchestrator_role(
            &database,
            &task_id,
            Some(CoordinationMode::Collaborative),
            "{}",
        )
        .await;
        RoleMembershipRepo::add(
            &*database,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id: task_role_id.clone(),
                actor_kind: ActorKind::Agent,
                actor_id: actor_id.clone(),
                status: RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Agent is an active orchestrator member");
        let source_event = DomainEventRepo::append_event(
            &*database,
            CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "task.transitioned".to_owned(),
                entity_type: "task".to_owned(),
                entity_id: task_id.clone(),
                actor_type: "system".to_owned(),
                actor_id: None,
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: None,
                payload_json: "{}".to_owned(),
                created_at: now.clone(),
            },
        )
        .await
        .expect("durable source event appends");
        let runtime = OrchestratorRuntime::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
            Arc::new(TaskService::new(
                Arc::clone(&database),
                Arc::clone(&event_bus),
            )),
        );
        assert_eq!(
            runtime
                .admit_signal(
                    &source_event,
                    WakeSignal {
                        work_unit_id: None,
                        target: WakeTarget::Task,
                    },
                )
                .await
                .expect("wake admits under policy P1"),
            1
        );
        let wake_id: String = sqlx::query_scalar(
            "SELECT id FROM orchestrator_wake WHERE event_id = ? AND task_id = ?",
        )
        .bind(&source_event.id)
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("exact wake id loads");
        let lease_owner = "pr6-action-receipt-fixture";
        OrchestratorWakeRepo::claim_orchestrator_wake(
            &*database,
            db::ClaimOrchestratorWake {
                lease_owner: lease_owner.to_owned(),
                now: now_rfc3339(),
                leased_until: "2099-01-01T00:00:00Z".to_owned(),
            },
        )
        .await
        .expect("wake claim succeeds")
        .expect("wake is leased");
        let execution_id = new_uuid_v4();
        let attempt = OrchestratorWakeRepo::reserve_orchestrator_wake_execution(
            &*database,
            db::ReserveOrchestratorWakeExecution {
                wake_id: wake_id.clone(),
                lease_owner: lease_owner.to_owned(),
                execution_id: execution_id.clone(),
                now: now.clone(),
            },
        )
        .await
        .expect("exact wake attempt reserves");
        let action_agent = db::AgentRepo::get_by_id(&*database, &actor_id)
            .await
            .expect("Agent loads")
            .expect("Agent exists");
        let action_daemon = DaemonRepo::get_by_id(&*database, &daemon_id)
            .await
            .expect("daemon loads")
            .expect("daemon exists");
        let executor_config_snapshot = serde_json::json!({
            "agent_id": &actor_id,
            "agent_daemon_id": action_agent.daemon_id,
            "daemon_authority": db::daemon_authority_snapshot(&action_agent, &action_daemon),
            "executor_type": "codex",
            "resolved_daemon_id": &daemon_id,
            "config": {},
        })
        .to_string();
        let start_event = CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "execution.started".to_owned(),
            entity_type: "execution".to_owned(),
            entity_id: execution_id.clone(),
            actor_type: "agent".to_owned(),
            actor_id: Some(actor_id.clone()),
            scope_type: "task".to_owned(),
            scope_id: task_id.clone(),
            correlation_id: source_event.correlation_id.clone(),
            causation_id: Some(source_event.id.clone()),
            causation_depth: 1,
            dedupe_key: Some(format!("execution.started:{execution_id}")),
            payload_json: "{}".to_owned(),
            created_at: now.clone(),
        };
        ExecutionRepo::create_orchestrator_execution(
            &*database,
            CreateExecution {
                id: execution_id.clone(),
                task_id: task_id.clone(),
                agent_id: Some(actor_id.clone()),
                actor_ref: Some(ActorRef::Agent(actor_id.clone())),
                role: "orchestrator".to_owned(),
                status: ExecutionStatus::Running,
                stop_reason: None,
                stopped_by: None,
                resume_policy: None,
                stopped_at: None,
                parent_execution_id: None,
                harness_session_id: None,
                agent_message_id: None,
                last_activity_at: None,
                summary: Some(json!({ "actions": actions }).to_string()),
                logs_path: None,
                before_sha: None,
                after_sha: None,
                error: None,
                executor_config_snapshot_json: Some(executor_config_snapshot),
                workspace_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            &wake_id,
            attempt.attempt_number,
            lease_owner,
            start_event.clone(),
        )
        .await
        .expect("exact orchestrator Execution starts");
        assert!(
            OrchestratorWakeRepo::transition_orchestrator_wake_execution(
                &*database,
                db::TransitionOrchestratorWakeExecution {
                    wake_id: wake_id.clone(),
                    attempt_number: attempt.attempt_number,
                    execution_id: execution_id.clone(),
                    lease_owner: None,
                    expected_state: Some("reserved".to_owned()),
                    state: "running".to_owned(),
                    last_error: None,
                    updated_at: now.clone(),
                },
            )
            .await
            .expect("attempt enters running state")
        );
        assert!(OrchestratorWakeRepo::transition_orchestrator_wake(
            &*database,
            db::TransitionOrchestratorWake {
                id: wake_id.clone(),
                expected_state: Some(OrchestratorWakeState::Leased),
                lease_owner: None,
                state: OrchestratorWakeState::Running,
                available_at: None,
                current_attempt: None,
                last_error: None,
                updated_at: now.clone(),
            },
        )
        .await
        .expect("wake enters running state"));
        ExecutionRepo::update(
            &*database,
            UpdateExecution {
                id: execution_id.clone(),
                status: Some(ExecutionStatus::Completed),
                stop_reason: None,
                stopped_by: None,
                resume_policy: None,
                stopped_at: None,
                external_session_id: None,
                agent_message_id: None,
                last_activity_at: None,
                summary: None,
                logs_path: None,
                before_sha: None,
                after_sha: None,
                error: None,
                executor_config_snapshot_json: None,
                updated_at: now.clone(),
            },
        )
        .await
        .expect("orchestrator Execution completes");
        let start_event = DomainEventRepo::get_event_by_dedupe(
            &*database,
            &format!("execution.started:{execution_id}"),
        )
        .await
        .expect("start event lookup succeeds")
        .expect("exact start event exists");
        let terminal_event = DomainEventRepo::append_event(
            &*database,
            CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "execution.completed".to_owned(),
                entity_type: "execution".to_owned(),
                entity_id: execution_id.clone(),
                actor_type: "agent".to_owned(),
                actor_id: Some(actor_id.clone()),
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: source_event.correlation_id.clone(),
                causation_id: Some(start_event.id.clone()),
                causation_depth: 2,
                dedupe_key: None,
                payload_json: "{}".to_owned(),
                created_at: now_rfc3339(),
            },
        )
        .await
        .expect("execution completion event appends before action replay");
        let execution = ExecutionRepo::get_by_id(&*database, &execution_id)
            .await
            .expect("Execution lookup succeeds")
            .expect("completed Execution exists");
        let wake = OrchestratorWakeRepo::get_orchestrator_wake(&*database, &wake_id)
            .await
            .expect("wake lookup succeeds")
            .expect("wake exists");
        Pr6CompletedExecutionFixture {
            database,
            event_bus,
            runtime,
            wake,
            execution,
            task_id,
            task_role_id,
            terminal_event,
        }
    }

    async fn append_coordination_decision_event(
        fixture: &Pr6CompletedExecutionFixture,
        proposal_action: &str,
    ) -> db::DomainEvent {
        let task = TaskRepo::get_by_id(&*fixture.database, &fixture.task_id, false)
            .await
            .expect("Task lookup succeeds")
            .expect("fixture Task exists");
        let project = ProjectRepo::get_by_id(&*fixture.database, &task.project_id)
            .await
            .expect("Project lookup succeeds")
            .expect("fixture Project exists");
        let decider = project.owner_id.expect("fixture Project has an owner");
        let now = now_rfc3339();
        let proposal_id = new_uuid_v4();
        let decision_id = new_uuid_v4();
        let digest = "0".repeat(64);
        let mut transaction = fixture
            .database
            .pool()
            .begin()
            .await
            .expect("decision fixture transaction begins");
        sqlx::query(
            "INSERT INTO proposal (
                id, task_id, proposer_actor_kind, proposer_actor_id,
                target_kind, target_id, action, reason, target_version,
                target_digest, required_policy_ref, required_policy_version,
                required_policy_digest, content_version, status,
                supersedes_proposal_id, created_at
             ) VALUES (?, ?, 'human', ?, 'task', ?, ?, 'review the plan', 1, ?,
                       'forge.task-coordination.envelope', 1, ?, 1, 'open', NULL, ?)",
        )
        .bind(&proposal_id)
        .bind(&fixture.task_id)
        .bind(&decider)
        .bind(&fixture.task_id)
        .bind(proposal_action)
        .bind(&digest)
        .bind(&digest)
        .bind(&now)
        .execute(&mut *transaction)
        .await
        .expect("Proposal fixture inserts");
        sqlx::query(
            "INSERT INTO decision_actor (decision_id, actor_kind, actor_id, task_id)
             VALUES (?, 'human', ?, ?)",
        )
        .bind(&decision_id)
        .bind(&decider)
        .bind(&fixture.task_id)
        .execute(&mut *transaction)
        .await
        .expect("Decision actor fixture inserts");
        sqlx::query(
            "INSERT INTO decision (
                id, task_id, proposal_id, proposal_version, outcome,
                rationale, policy_ref, policy_version, policy_digest, created_at
             ) VALUES (?, ?, ?, 1, 'approve', 'approved', NULL, NULL, NULL, ?)",
        )
        .bind(&decision_id)
        .bind(&fixture.task_id)
        .bind(&proposal_id)
        .bind(&now)
        .execute(&mut *transaction)
        .await
        .expect("Decision fixture inserts");
        transaction
            .commit()
            .await
            .expect("decision fixture transaction commits");
        db::DomainEventRepo::append_event(
            &*fixture.database,
            db::CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "decision.recorded".to_owned(),
                entity_type: "decision".to_owned(),
                entity_id: decision_id,
                actor_type: "human".to_owned(),
                actor_id: Some(decider),
                scope_type: "task".to_owned(),
                scope_id: fixture.task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: None,
                payload_json: "{}".to_owned(),
                created_at: now,
            },
        )
        .await
        .expect("decision.recorded event appends")
    }

    #[tokio::test]
    async fn coordination_plan_decision_does_not_wake_the_event_driven_orchestrator() {
        let fixture = completed_pr6_execution_fixture(Vec::new()).await;
        let plan_decision_event = append_coordination_decision_event(
            &fixture,
            crate::task_coordination::COORDINATION_PLAN_PROPOSAL_ACTION,
        )
        .await;
        assert!(
            fixture
                .runtime
                .classify_event(&plan_decision_event)
                .await
                .expect("plan Decision classification succeeds")
                .is_none(),
            "the deterministic plan materialization path owns an approved plan; a generic decision wake would create unpinned WorkUnits"
        );

        let ordinary_decision_event = append_coordination_decision_event(&fixture, "merge").await;
        assert!(
            fixture
                .runtime
                .classify_event(&ordinary_decision_event)
                .await
                .expect("ordinary Decision classification succeeds")
                .is_some(),
            "an ordinary Decision on the coordinator proposal still wakes its proposer"
        );
    }

    #[tokio::test]
    async fn agent_prompt_contexts_never_expose_project_repository_source_paths() {
        let fixture = completed_pr6_execution_fixture(Vec::new()).await;
        let task = TaskRepo::get_by_id(&*fixture.database, &fixture.task_id, false)
            .await
            .expect("Task lookup succeeds")
            .expect("fixture Task exists");
        let now = now_rfc3339();
        let repo_id = new_uuid_v4();
        let source_path = "/srv/forge/projects/firepos/source".to_owned();
        db::RepoRepo::create(
            &*fixture.database,
            db::CreateRepo {
                id: repo_id.clone(),
                project_id: task.project_id.clone(),
                name: "firepos".to_owned(),
                remote_url: "https://example.invalid/firepos.git".to_owned(),
                local_path: Some(source_path.clone()),
                work_mode: db::WorkMode::DirectMerge,
                default_branch: "main".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Project source repository creates");
        sqlx::query("UPDATE task SET repo_id = ? WHERE id = ?")
            .bind(&repo_id)
            .bind(&fixture.task_id)
            .execute(fixture.database.pool())
            .await
            .expect("fixture Task names its primary repository");
        let role = TaskRoleRepo::get_by_id(&*fixture.database, &fixture.task_role_id)
            .await
            .expect("TaskRole lookup succeeds")
            .expect("fixture TaskRole exists");
        let members = RoleMembershipRepo::list_by_role(&*fixture.database, &role.id, false)
            .await
            .expect("TaskRole memberships load");
        let policy = TaskRoleOrchestratorPolicy::parse(&role.policy_json)
            .expect("fixture TaskRole policy parses");
        let context = fixture
            .runtime
            .build_context(&fixture.wake, &role, &members, &policy, None)
            .await
            .expect("coordinator context builds");
        assert_eq!(context["repository"]["id"], repo_id);
        assert_eq!(context["repository"]["name"], "firepos");
        assert_eq!(context["repository"]["default_branch"], "main");
        assert!(
            context["repository"].get("local_path").is_none(),
            "coordinator context must not expose the Project source path"
        );
        let rendered = serde_json::to_string(&context).expect("context serializes");
        assert!(
            !rendered.contains(&source_path),
            "coordinator context leaked the Project source local_path"
        );
    }

    async fn seed_approved_unmaterialized_plan(fixture: &Pr6CompletedExecutionFixture) -> String {
        let now = now_rfc3339();
        let artifact_id = new_uuid_v4();
        let request_id = new_uuid_v4();
        let digest = "a".repeat(64);
        let mut transaction = fixture
            .database
            .pool()
            .begin()
            .await
            .expect("plan fixture transaction begins");
        sqlx::query(
            "INSERT INTO artifact_execution_producer (artifact_id, execution_id, task_id)
             VALUES (?, ?, ?)",
        )
        .bind(&artifact_id)
        .bind(&fixture.execution.id)
        .bind(&fixture.task_id)
        .execute(&mut *transaction)
        .await
        .expect("plan Artifact producer fixture inserts");
        sqlx::query(
            "INSERT INTO artifact (
                id, task_id, kind, storage_kind, content, content_ref,
                metadata_json, digest, created_at
             ) VALUES (?, ?, 'work_unit_plan', 'inline', '{}', NULL, '{}', ?, ?)",
        )
        .bind(&artifact_id)
        .bind(&fixture.task_id)
        .bind(&digest)
        .bind(&now)
        .execute(&mut *transaction)
        .await
        .expect("plan Artifact fixture inserts");
        sqlx::query(
            "INSERT INTO task_coordination_request (
                id, task_id, authorization_version, mode, brief_json,
                objective_digest, request_digest, idempotency_key, state,
                plan_artifact_id, version, created_at, updated_at
             ) VALUES (?, ?, 1, 'proposal', '{}', ?, ?, 'approved-plan-fixture',
                       'plan_ready', ?, 2, ?, ?)",
        )
        .bind(&request_id)
        .bind(&fixture.task_id)
        .bind(&digest)
        .bind(&digest)
        .bind(&artifact_id)
        .bind(&now)
        .bind(&now)
        .execute(&mut *transaction)
        .await
        .expect("coordination request fixture inserts");
        sqlx::query(
            "INSERT INTO task_coordination_plan (
                artifact_id, task_id, request_id, authorization_version,
                plan_digest, state, version, created_at, updated_at
             ) VALUES (?, ?, ?, 1, ?, 'approved', 1, ?, ?)",
        )
        .bind(&artifact_id)
        .bind(&fixture.task_id)
        .bind(&request_id)
        .bind(&digest)
        .bind(&now)
        .bind(&now)
        .execute(&mut *transaction)
        .await
        .expect("approved plan fixture inserts");
        transaction
            .commit()
            .await
            .expect("plan fixture transaction commits");
        artifact_id
    }

    #[tokio::test]
    async fn approved_unmaterialized_plan_rejects_orchestrator_work_unit_creation() {
        let action = OrchestratorAction::CreateWorkUnit {
            title: "Unplanned WorkUnit".to_owned(),
            scope: "must not be created outside the approved plan".to_owned(),
            role: "orchestrator".to_owned(),
            parent_work_unit_id: None,
            assigned_actor: None,
            requires_integration: false,
            review_subject: None,
        };
        let fixture = completed_pr6_execution_fixture(vec![action]).await;
        assert!(
            !fixture
                .runtime
                .has_approved_unmaterialized_coordination_plan(&fixture.task_id)
                .await
                .expect("plan state lookup succeeds"),
            "fixture starts without an approved plan"
        );
        seed_approved_unmaterialized_plan(&fixture).await;
        assert!(fixture
            .runtime
            .has_approved_unmaterialized_coordination_plan(&fixture.task_id)
            .await
            .expect("plan state lookup succeeds"));
        assert!(fixture
            .runtime
            .reconcile_orchestrator_terminal(&fixture.terminal_event)
            .await
            .expect("terminal reconciliation handles the typed plan conflict"));
        let units: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM work_unit WHERE task_id = ?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.database.pool())
            .await
            .expect("WorkUnit count loads");
        assert_eq!(
            units, 0,
            "the approved plan is the only creator of its WorkUnits"
        );
        let wake =
            db::OrchestratorWakeRepo::get_orchestrator_wake(&*fixture.database, &fixture.wake.id)
                .await
                .expect("wake lookup succeeds")
                .expect("wake exists");
        assert_eq!(wake.state, OrchestratorWakeState::Failed);
        assert!(wake
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("coordination.plan_pending_materialization")));
    }

    #[tokio::test]
    async fn human_can_complete_an_orchestrator_created_work_unit_after_its_execution() {
        let action = OrchestratorAction::CreateWorkUnit {
            title: "Human-completable WorkUnit".to_owned(),
            scope: "the Human closes the created scope explicitly".to_owned(),
            role: "orchestrator".to_owned(),
            parent_work_unit_id: None,
            assigned_actor: None,
            requires_integration: false,
            review_subject: None,
        };
        let fixture = completed_pr6_execution_fixture(vec![action]).await;
        assert!(fixture
            .runtime
            .reconcile_orchestrator_terminal(&fixture.terminal_event)
            .await
            .expect("completed orchestrator action applies"));
        let work_unit_id: String = sqlx::query_scalar("SELECT id FROM work_unit WHERE task_id = ?")
            .bind(&fixture.task_id)
            .fetch_one(fixture.database.pool())
            .await
            .expect("orchestrator-created WorkUnit loads");
        let owner_id: String = sqlx::query_scalar(
            "SELECT project.owner_id
             FROM project JOIN task ON task.project_id = project.id
             WHERE task.id = ?",
        )
        .bind(&fixture.task_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("Task Project owner loads");
        let work_units = fixture
            .runtime
            .task_service
            .orchestrator_work_unit_service();
        let completed = work_units
            .transition(
                CollaborationActorSource::Human(owner_id),
                &work_unit_id,
                1,
                WorkUnitStatus::Completed,
            )
            .await
            .expect("a Human may complete the WorkUnit after the orchestrator Execution finished");
        assert_eq!(completed.status, WorkUnitStatus::Completed);
    }

    #[tokio::test]
    async fn pr6_effect_commit_completes_receipt_before_policy_change_and_pending_action_fails_closed(
    ) {
        use db::{OrchestratorWakeRepo, ReserveOrchestratorAction, TaskRoleRepo, UpdateTaskRole};

        let first_action = OrchestratorAction::Message {
            target: ActionTarget::Task,
            work_unit_id: None,
            body: "committed under policy P1".to_owned(),
        };
        let pending_action = OrchestratorAction::Message {
            target: ActionTarget::Task,
            work_unit_id: None,
            body: "must not apply under policy P2".to_owned(),
        };
        let fixture =
            completed_pr6_execution_fixture(vec![first_action.clone(), pending_action.clone()])
                .await;
        let action_digest = hex::encode(sha2::Sha256::digest(
            serde_json::to_vec(&first_action).expect("first action serializes"),
        ));
        let result_id = new_uuid_v4();
        OrchestratorWakeRepo::reserve_orchestrator_action(
            &*fixture.database,
            ReserveOrchestratorAction {
                execution_id: fixture.execution.id.clone(),
                action_index: 0,
                action_type: "message".to_owned(),
                action_digest,
                result_id: result_id.clone(),
                now: now_rfc3339(),
            },
        )
        .await
        .expect("action reserves under P1");
        CollaborationService::new(
            Arc::clone(&fixture.database),
            Arc::clone(&fixture.event_bus),
        )
        .create_message_with_id(
            CollaborationActorSource::Execution(fixture.execution.id.clone()),
            CreateMessageInput {
                task_id: fixture.task_id.clone(),
                target: db::CollaborationTarget::Task,
                work_unit_id: None,
                body: "committed under policy P1".to_owned(),
                artifact_ids: Vec::new(),
            },
            result_id.clone(),
        )
        .await
        .expect("effect and event commit under the current P1 snapshot");
        let receipt_state: String = sqlx::query_scalar(
            "SELECT state FROM orchestrator_action WHERE execution_id = ? AND action_index = 0",
        )
        .bind(&fixture.execution.id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("action receipt is queryable immediately after the effect commit");
        assert_eq!(receipt_state, "completed");

        TaskRoleRepo::update(
            &*fixture.database,
            UpdateTaskRole {
                id: fixture.task_role_id.clone(),
                expected_version: test_task_role_version(&fixture.database, &fixture.task_role_id)
                    .await,
                coordination_mode: None,
                policy_json: Some(r#"{"allowed_actions":["proposal"]}"#.to_owned()),
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("TaskRole changes to P2 after the effect transaction");

        assert!(fixture
            .runtime
            .reconcile_orchestrator_terminal(&fixture.terminal_event)
            .await
            .expect("replayed terminal event is reconciled"));
        let wake =
            OrchestratorWakeRepo::get_orchestrator_wake(&*fixture.database, &fixture.wake.id)
                .await
                .expect("wake lookup succeeds")
                .expect("wake persists");
        assert_eq!(wake.state, OrchestratorWakeState::Failed);
        assert!(wake.last_error.as_deref().is_some_and(
            |error| error.contains("TaskRole version, coordination, or policy changed")
        ));

        let action_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM orchestrator_action WHERE execution_id = ?")
                .bind(&fixture.execution.id)
                .fetch_one(fixture.database.pool())
                .await
                .expect("action ledger count loads");
        assert_eq!(
            action_rows, 1,
            "the pending action is not reserved under P2"
        );
        let first_effects: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM message WHERE id = ?")
            .bind(&result_id)
            .fetch_one(fixture.database.pool())
            .await
            .expect("committed effect remains durable");
        assert_eq!(first_effects, 1);
        let pending_effects: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM message WHERE task_id = ? AND body = ?")
                .bind(&fixture.task_id)
                .bind("must not apply under policy P2")
                .fetch_one(fixture.database.pool())
                .await
                .expect("pending action effect count loads");
        assert_eq!(pending_effects, 0);
        let first_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE event_type = 'message.created' AND entity_id = ?",
        )
        .bind(&result_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("committed event remains durable");
        assert_eq!(first_events, 1);
    }

    #[tokio::test]
    async fn pr6_reserved_action_losing_policy_race_fails_its_completed_wake() {
        use db::{
            DomainEventRepo, OrchestratorWakeRepo, ReserveOrchestratorAction, TaskRoleRepo,
            UpdateTaskRole,
        };

        let action = OrchestratorAction::Message {
            target: ActionTarget::Task,
            work_unit_id: None,
            body: "A stable action result".to_owned(),
        };
        let fixture = completed_pr6_execution_fixture(vec![action.clone()]).await;
        let action_digest = hex::encode(sha2::Sha256::digest(
            serde_json::to_vec(&action).expect("message action serializes"),
        ));
        let result_id = new_uuid_v4();
        OrchestratorWakeRepo::reserve_orchestrator_action(
            &*fixture.database,
            ReserveOrchestratorAction {
                execution_id: fixture.execution.id.clone(),
                action_index: 0,
                action_type: "message".to_owned(),
                action_digest,
                result_id: result_id.clone(),
                now: now_rfc3339(),
            },
        )
        .await
        .expect("typed action reserves under P1");
        TaskRoleRepo::update(
            &*fixture.database,
            UpdateTaskRole {
                id: fixture.task_role_id.clone(),
                expected_version: test_task_role_version(&fixture.database, &fixture.task_role_id)
                    .await,
                coordination_mode: None,
                policy_json: Some(r#"{"allowed_actions":["proposal"]}"#.to_owned()),
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("TaskRole changes to P2 before the effect transaction");

        let start_event = DomainEventRepo::get_event_by_dedupe(
            &*fixture.database,
            &format!("execution.started:{}", fixture.execution.id),
        )
        .await
        .expect("start event lookup succeeds")
        .expect("exact start event exists");
        let actor_id = fixture
            .execution
            .actor_id
            .as_deref()
            .expect("orchestrator Execution has its exact Actor id");
        let mut transaction = fixture
            .database
            .pool()
            .begin()
            .await
            .expect("write transaction begins");
        sqlx::query(
            "INSERT INTO message (
                id, task_id, sender_actor_kind, sender_actor_id, target_kind,
                target_actor_kind, target_actor_id, target_role_id, body, created_at
             ) VALUES (?, ?, 'agent', ?, 'task', NULL, NULL, NULL, 'stale output', ?)",
        )
        .bind(&result_id)
        .bind(&fixture.task_id)
        .bind(actor_id)
        .bind(now_rfc3339())
        .execute(&mut *transaction)
        .await
        .expect("effect row inserts before its guarded event");
        let stale_event = db::CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: "message.created".to_owned(),
            entity_type: "message".to_owned(),
            entity_id: result_id.clone(),
            actor_type: "agent".to_owned(),
            actor_id: Some(actor_id.to_owned()),
            scope_type: "task".to_owned(),
            scope_id: fixture.task_id.clone(),
            correlation_id: start_event.correlation_id,
            causation_id: Some(start_event.id),
            causation_depth: 2,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: now_rfc3339(),
        };
        let guard_error =
            DomainEventRepo::append_event_in_tx(&*fixture.database, &mut transaction, &stale_event)
                .await
                .expect_err("the policy guard rejects output in its effect transaction");
        transaction
            .rollback()
            .await
            .expect("rejected effect transaction rolls back");
        assert!(matches!(guard_error, db::DbError::StaleOrchestratorAction));
        let effect_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM message WHERE id = ?")
            .bind(&result_id)
            .fetch_one(fixture.database.pool())
            .await
            .expect("rolled-back effect count loads");
        let event_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event WHERE event_type = 'message.created' AND entity_id = ?",
        )
        .bind(&result_id)
        .fetch_one(fixture.database.pool())
        .await
        .expect("rolled-back event count loads");
        assert_eq!(effect_count, 0);
        assert_eq!(event_count, 0);

        assert!(fixture
            .runtime
            .reconcile_orchestrator_terminal(&fixture.terminal_event)
            .await
            .expect("stale completed wake reconciles deterministically"));
        let wake =
            OrchestratorWakeRepo::get_orchestrator_wake(&*fixture.database, &fixture.wake.id)
                .await
                .expect("wake lookup succeeds")
                .expect("wake remains durable");
        assert_eq!(wake.state, OrchestratorWakeState::Failed);
        assert!(wake.last_error.as_deref().is_some_and(|error| {
            error.contains("TaskRole version, coordination, or policy changed")
        }));
        let action_state: String =
            sqlx::query_scalar("SELECT state FROM orchestrator_action WHERE result_id = ?")
                .bind(&result_id)
                .fetch_one(fixture.database.pool())
                .await
                .expect("stale action reservation remains auditable");
        assert_eq!(action_state, "reserved");
    }

    #[tokio::test]
    async fn pr6_v095_bootstrap_reconciles_head_cursor_once_with_mode_exact_targets() {
        let source_migrations =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../db/migrations");
        let pre_v095 = tempfile::tempdir().expect("pre-V095 migration directory creates");
        for entry in std::fs::read_dir(&source_migrations).expect("migration directory reads") {
            let entry = entry.expect("migration entry reads");
            let path = entry.path();
            let Some(filename) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(version) = filename
                .strip_prefix('V')
                .and_then(|name| name.split_once("__"))
                .and_then(|(version, _)| version.parse::<i64>().ok())
            else {
                continue;
            };
            if version > 94 {
                continue;
            }
            std::fs::copy(&path, pre_v095.path().join(filename))
                .expect("pre-V095 migration copies");
        }

        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations_from(&pool, pre_v095.path())
            .await
            .expect("schema stops at V094");
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(8));
        let human_a = test_user(&database, "Bootstrap A").await;
        let human_b = test_user(&database, "Bootstrap B").await;
        let project_id = test_project(&database, &human_a).await;

        let collaborative_task =
            test_task(&database, &project_id, "Collaborative pre-cutover").await;
        let collaborative_role = test_orchestrator_role(
            &database,
            &collaborative_task,
            Some(CoordinationMode::Collaborative),
            "{}",
        )
        .await;
        test_membership(
            &database,
            &collaborative_role,
            &human_a,
            RoleMembershipStatus::Active,
        )
        .await;
        test_membership(
            &database,
            &collaborative_role,
            &human_b,
            RoleMembershipStatus::Active,
        )
        .await;

        let independent_task = test_task(&database, &project_id, "Independent pre-cutover").await;
        let independent_role = test_orchestrator_role(
            &database,
            &independent_task,
            Some(CoordinationMode::Independent),
            "{}",
        )
        .await;
        test_membership(
            &database,
            &independent_role,
            &human_a,
            RoleMembershipStatus::Active,
        )
        .await;
        test_membership(
            &database,
            &independent_role,
            &human_b,
            RoleMembershipStatus::Active,
        )
        .await;

        let independent_unique_task =
            test_task(&database, &project_id, "Independent unique pre-cutover").await;
        let independent_unique_role = test_orchestrator_role(
            &database,
            &independent_unique_task,
            Some(CoordinationMode::Independent),
            "{}",
        )
        .await;
        test_membership(
            &database,
            &independent_unique_role,
            &human_a,
            RoleMembershipStatus::Active,
        )
        .await;

        let partitioned_task = test_task(&database, &project_id, "Partitioned pre-cutover").await;
        let partitioned_role = test_orchestrator_role(
            &database,
            &partitioned_task,
            Some(CoordinationMode::Partitioned),
            "{}",
        )
        .await;
        test_membership(
            &database,
            &partitioned_role,
            &human_a,
            RoleMembershipStatus::Active,
        )
        .await;
        test_membership(
            &database,
            &partitioned_role,
            &human_b,
            RoleMembershipStatus::Active,
        )
        .await;
        let work_unit_id = new_uuid_v4();
        let work_unit_created_at = now_rfc3339();
        // Seed the historical V094 shape without invoking the current mapper.
        sqlx::query("INSERT INTO work_unit (id, task_id, title, scope, status, role, assigned_actor_kind, assigned_actor_id, requires_integration, created_by_kind, created_by_id, version, created_at, updated_at) VALUES (?, ?, 'Exact orchestrator assignment', 'One explicit orchestrator allocation', 'open', 'orchestrator', 'human', ?, 0, 'human', ?, 1, ?, ?)")
            .bind(&work_unit_id).bind(&partitioned_task).bind(&human_a).bind(&human_a)
            .bind(&work_unit_created_at).bind(&work_unit_created_at)
            .execute(database.pool()).await.expect("historical partitioned WorkUnit allocation creates");

        set_orchestrator_cursor_to_head(&database).await;
        let before_v095_head: i64 = sqlx::query_scalar(
            "SELECT last_sequence FROM event_consumer_cursor WHERE consumer_name = 'task-orchestrator-wakes'",
        )
        .fetch_one(database.pool())
        .await
        .expect("consumer cursor is at the pre-upgrade head");

        db::run_migrations_from(database.pool(), &source_migrations)
            .await
            .expect("V095 applies after the consumer cursor is already at head");
        let seeded_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event WHERE event_type = 'orchestrator.bootstrap_reconciled'",
        )
        .fetch_one(database.pool())
        .await
        .expect("bootstrap events are durable");
        assert_eq!(
            seeded_events, 4,
            "collaborative fans out; independent requires a unique member; partitioned requires assignment"
        );
        let ambiguous_independent_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM domain_event
             WHERE event_type = 'orchestrator.bootstrap_reconciled' AND entity_id = ?",
        )
        .bind(&independent_role)
        .fetch_one(database.pool())
        .await
        .expect("ambiguous independent role is not bootstrapped");
        assert_eq!(ambiguous_independent_events, 0);
        let cursor_after_upgrade: i64 = sqlx::query_scalar(
            "SELECT last_sequence FROM event_consumer_cursor WHERE consumer_name = 'task-orchestrator-wakes'",
        )
        .fetch_one(database.pool())
        .await
        .expect("upgrade preserves the old cursor");
        assert_eq!(cursor_after_upgrade, before_v095_head);

        let task_service = Arc::new(TaskService::new(
            Arc::clone(&database),
            Arc::clone(&event_bus),
        ));
        let runtime =
            OrchestratorRuntime::new(Arc::clone(&database), Arc::clone(&event_bus), task_service);
        let reconciled = runtime
            .run_once(20)
            .await
            .expect("bootstrap obligations run through the durable wake consumer");
        assert_eq!(reconciled.processed_events, 4);
        assert_eq!(reconciled.admitted_wakes, 4);
        assert_eq!(reconciled.dispatched_wakes, 4);

        let mode_counts: Vec<(String, i64)> = sqlx::query_as(
            "SELECT tr.coordination_mode, COUNT(*)
             FROM orchestrator_wake wake
             JOIN task_role tr ON tr.id = wake.task_role_id
             GROUP BY tr.coordination_mode ORDER BY tr.coordination_mode",
        )
        .fetch_all(database.pool())
        .await
        .expect("bootstrap targeting follows each coordination mode");
        assert_eq!(
            mode_counts,
            vec![
                ("collaborative".to_owned(), 2),
                ("independent".to_owned(), 1),
                ("partitioned".to_owned(), 1),
            ]
        );
        let pending_human: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM orchestrator_wake WHERE state = 'awaiting_human'",
        )
        .fetch_one(database.pool())
        .await
        .expect("Human bootstrap work stays pending");
        assert_eq!(pending_human, 4);
        let executions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM execution WHERE role = 'orchestrator'")
                .fetch_one(database.pool())
                .await
                .expect("Human bootstrap does not create Executions");
        assert_eq!(executions, 0);

        db::run_migrations_from(database.pool(), &source_migrations)
            .await
            .expect("migration discovery remains idempotent");
        let repeated = runtime
            .run_once(20)
            .await
            .expect("repeated reconciliation has no new bootstrap event");
        assert_eq!(repeated.claimed_events, 0);
        let wake_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orchestrator_wake")
            .fetch_one(database.pool())
            .await
            .expect("wake count remains stable");
        assert_eq!(wake_count, 4);
    }

    #[derive(Clone)]
    struct Pr6RecordingHarnessAdapter {
        response: String,
        observed: Arc<std::sync::Mutex<Vec<HarnessObservation>>>,
        calls: Option<Arc<std::sync::atomic::AtomicUsize>>,
        started: Option<Arc<tokio::sync::Notify>>,
    }

    #[async_trait::async_trait]
    impl executors::HarnessAdapter for Pr6RecordingHarnessAdapter {
        fn kind(&self) -> executors::ExecutorKind {
            executors::ExecutorKind::Codex
        }

        fn interpret_execution_policy(
            &self,
            config: &Value,
        ) -> executors::HarnessPolicyInterpretation {
            executors::HarnessPolicyInterpretation {
                permission_policy: config
                    .get("permission_policy")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
                isolation_posture: config
                    .get("sandbox")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
            }
        }

        async fn discover_options(
            &self,
            _context: executors::DiscoverContext,
        ) -> std::result::Result<executors::DiscoveredOptions, executors::ExecutorError> {
            Ok(executors::DiscoveredOptions::default())
        }

        async fn execute(
            &self,
            context: executors::ExecutionContext,
        ) -> std::result::Result<executors::ExecutionResult, executors::ExecutorError> {
            if let Some(calls) = self.calls.as_ref() {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            if let Some(started) = self.started.as_ref() {
                started.notify_one();
            }
            self.observed.lock().expect("observation mutex").push((
                context.invocation,
                context
                    .agent_config
                    .get("sandbox")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                context.role,
            ));
            Ok(executors::ExecutionResult {
                status: executors::ExecutionOutcome::Completed,
                summary: Some(self.response.clone()),
                ..Default::default()
            })
        }

        async fn cancel(
            &self,
            _execution_id: &str,
        ) -> std::result::Result<(), executors::ExecutorError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn pr6_agent_capacity_retries_then_starts_fresh_execution_and_replays_typed_actions() {
        use db::{
            ActorKind, AgentRepo, AgentStatus, CoordinationMode, CreateAgent, CreateDomainEvent,
            CreateExecution, CreateProject, CreateRoleMembership, CreateTask, CreateTaskRole,
            DaemonRepo, DaemonStatus, DomainEventRepo, ExecutionRepo, ExecutionStatus,
            HarnessSessionRepo, ProjectRepo, RoleMembershipRepo, RoleMembershipStatus, TaskRepo,
            TaskRoleRepo, UpdateDaemonReport, UpsertDaemon, WorkUnitRepo,
        };

        let pool = db::create_sqlite_pool("sqlite::memory:")
            .await
            .expect("SQLite pool creates");
        db::run_migrations(&pool).await.expect("schema migrates");
        let database = Arc::new(db::SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(16));
        let now = now_rfc3339();
        let agent_owner_id = test_admin_user(&database, "PR6 orchestrator Agent owner").await;

        let daemon_id = new_uuid_v4();
        DaemonRepo::upsert_by_machine_id(
            &*database,
            UpsertDaemon {
                id: daemon_id.clone(),
                machine_id: crate::embedded_daemon::embedded_machine_id(),
                hostname: "pr6-embedded-test".to_owned(),
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                agent_version: None,
                labels_json: "{}".to_owned(),
                status: DaemonStatus::Online,
                registration_token_hash: None,
                owner_id: Some(agent_owner_id.clone()),
                visibility: "global".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("embedded daemon creates");
        DaemonRepo::update_report(
            &*database,
            UpdateDaemonReport {
                id: daemon_id.clone(),
                detected_clis_json: r#"[{"kind":"codex","availability":"authenticated"}]"#
                    .to_owned(),
                labels_json: None,
                status: DaemonStatus::Online,
                last_report_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Codex capability is advertised");

        let agent_id = new_uuid_v4();
        AgentRepo::create(
            &*database,
            CreateAgent {
                id: agent_id.clone(),
                name: "PR6 orchestrator".to_owned(),
                description: None,
                executor_type: "codex".to_owned(),
                model: None,
                reasoning_effort: None,
                permission_policy: None,
                prompt_template: None,
                capabilities_json: "[]".to_owned(),
                config_json: "{}".to_owned(),
                credential_ref: None,
                daemon_id: Some(daemon_id.clone()),
                max_concurrent_tasks: 1,
                heartbeat_interval_seconds: 30,
                max_missed_heartbeats: 3,
                status: AgentStatus::Idle,
                last_heartbeat_at: None,
                is_default: false,
                paused: false,
                owner_id: Some(agent_owner_id.clone()),
                visibility: "global".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("CLI Agent creates");

        let project_id = new_uuid_v4();
        ProjectRepo::create(
            &*database,
            CreateProject {
                id: project_id.clone(),
                name: "PR6 Agent wake".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: Some(agent_owner_id),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("project creates");
        let task_id = new_uuid_v4();
        TaskRepo::create(
            &*database,
            CreateTask {
                repositories: Vec::new(),
                id: task_id.clone(),
                project_id,
                repo_id: None,
                parent_task_id: None,
                title: "Create bounded work and request merge approval".to_owned(),
                description: Some("Only a small task-scoped action set is authorized.".to_owned()),
                lifecycle_state: db::TaskLifecycleState::Ready,
                is_automation: false,
                priority: 0,
                subtask_order: None,
                merge_config: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("task creates");
        let orchestrator_role_id = new_uuid_v4();
        TaskRoleRepo::create(
            &*database,
            db::CreateTaskRole {
                id: orchestrator_role_id.clone(),
                task_id: task_id.clone(),
                role: "orchestrator".to_owned(),
                coordination_mode: Some(CoordinationMode::Collaborative),
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("orchestrator TaskRole creates");
        grant_test_orchestration_capability(&database, &orchestrator_role_id).await;
        RoleMembershipRepo::add(
            &*database,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id: orchestrator_role_id.clone(),
                actor_kind: ActorKind::Agent,
                actor_id: agent_id.clone(),
                status: RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Agent holds active orchestrator membership");
        TaskRoleRepo::create(
            &*database,
            CreateTaskRole {
                id: new_uuid_v4(),
                task_id: task_id.clone(),
                role: "implementer".to_owned(),
                coordination_mode: Some(CoordinationMode::Independent),
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("bounded WorkUnit target role exists");
        let existing_sequence: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM domain_event")
                .fetch_one(database.pool())
                .await
                .expect("current durable event sequence is queryable");
        sqlx::query(
            "INSERT INTO event_consumer_cursor (consumer_name, last_sequence, version, updated_at)
             VALUES ('task-orchestrator-wakes', ?, 1, ?)
             ON CONFLICT(consumer_name) DO UPDATE SET
                 last_sequence = excluded.last_sequence,
                 version = event_consumer_cursor.version + 1,
                 updated_at = excluded.updated_at",
        )
        .bind(existing_sequence)
        .bind(now_rfc3339())
        .execute(database.pool())
        .await
        .expect("test starts its consumer at the durable backlog boundary");

        let worker_execution_id = new_uuid_v4();
        let worker_agent = AgentRepo::get_by_id(&*database, &agent_id)
            .await
            .expect("worker Agent loads")
            .expect("worker Agent exists");
        let worker_daemon = DaemonRepo::get_by_id(&*database, &daemon_id)
            .await
            .expect("worker daemon loads")
            .expect("worker daemon exists");
        let worker_config_snapshot = serde_json::json!({
            "agent_id": worker_agent.id,
            "agent_daemon_id": worker_agent.daemon_id,
            "daemon_authority": db::daemon_authority_snapshot(&worker_agent, &worker_daemon),
            "executor_type": worker_agent.executor_type,
            "resolved_daemon_id": worker_daemon.id,
            "config": {},
        })
        .to_string();
        ExecutionRepo::create(
            &*database,
            CreateExecution {
                id: worker_execution_id.clone(),
                task_id: task_id.clone(),
                agent_id: Some(agent_id.clone()),
                actor_ref: Some(ActorRef::Agent(agent_id.clone())),
                role: "implementer".to_owned(),
                status: ExecutionStatus::Running,
                stop_reason: None,
                stopped_by: None,
                resume_policy: None,
                stopped_at: None,
                parent_execution_id: None,
                harness_session_id: None,
                agent_message_id: None,
                last_activity_at: None,
                summary: None,
                logs_path: None,
                before_sha: None,
                after_sha: None,
                error: None,
                executor_config_snapshot_json: Some(worker_config_snapshot),
                workspace_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("busy Worker execution creates");

        let cause = DomainEventRepo::append_event(
            &*database,
            CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: "task.transitioned".to_owned(),
                entity_type: "task".to_owned(),
                entity_id: task_id.clone(),
                actor_type: "system".to_owned(),
                actor_id: None,
                scope_type: "task".to_owned(),
                scope_id: task_id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: None,
                payload_json: "{}".to_owned(),
                created_at: now.clone(),
            },
        )
        .await
        .expect("durable cause appends without publishing EventBus hint");
        let action_response = serde_json::json!({
            "actions": [
                {
                    "type": "create_work_unit",
                    "title": "Bounded follow-up",
                    "scope": "Implement one isolated behavior",
                    "role": "implementer",
                    "parent_work_unit_id": null,
                    "assigned_actor": null,
                    "requires_integration": false
                },
                {
                    "type": "proposal",
                    "target": {"kind": "task", "id": task_id},
                    "action": "merge",
                    "reason": "The integration workspace is ready for explicit human review.",
                    "target_version": 1,
                    "target_digest": null
                }
            ]
        })
        .to_string();
        let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let workspace_root = tempfile::tempdir().expect("workspace root creates");
        let task_service = Arc::new(
            TaskService::new(Arc::clone(&database), Arc::clone(&event_bus))
                .with_task_executor(Arc::new(executors::AdapterExecutor::new({
                    let mut registry = executors::HarnessAdapterRegistry::new();
                    registry.register(Box::new(Pr6RecordingHarnessAdapter {
                        response: action_response,
                        observed: Arc::clone(&observed),
                        calls: None,
                        started: None,
                    }));
                    Arc::new(registry)
                })))
                .with_adapter_registry(Arc::new(cli_adapters::default_registry()))
                .with_workspace_root(workspace_root.path().to_path_buf()),
        );
        let runtime =
            OrchestratorRuntime::new(Arc::clone(&database), Arc::clone(&event_bus), task_service);

        let deferred = runtime
            .run_once(10)
            .await
            .expect("busy wake is consumed durably");
        assert_eq!(deferred.admitted_wakes, 1);
        assert_eq!(deferred.retried_wakes, 1);
        let wake_id: String = sqlx::query_scalar(
            "SELECT id FROM orchestrator_wake WHERE event_id = ? AND task_id = ?",
        )
        .bind(&cause.id)
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("wake obligation exists");
        let pending_state: String =
            sqlx::query_scalar("SELECT state FROM orchestrator_wake WHERE id = ?")
                .bind(&wake_id)
                .fetch_one(database.pool())
                .await
                .expect("retry state is stored");
        assert_eq!(pending_state, "pending");
        let attempts_before_capacity_clears: i64 =
            sqlx::query_scalar("SELECT attempt_count FROM orchestrator_wake WHERE id = ?")
                .bind(&wake_id)
                .fetch_one(database.pool())
                .await
                .expect("attempt count is stored");
        assert_eq!(attempts_before_capacity_clears, 0);

        ExecutionRepo::update(
            &*database,
            db::UpdateExecution {
                id: worker_execution_id,
                status: Some(ExecutionStatus::Completed),
                stop_reason: None,
                stopped_by: None,
                resume_policy: None,
                stopped_at: None,
                external_session_id: None,
                agent_message_id: None,
                last_activity_at: None,
                summary: Some(Some("worker done".to_owned())),
                logs_path: None,
                before_sha: None,
                after_sha: None,
                error: None,
                executor_config_snapshot_json: None,
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("capacity frees");
        sqlx::query("UPDATE orchestrator_wake SET available_at = ? WHERE id = ?")
            .bind(now_rfc3339())
            .bind(&wake_id)
            .execute(database.pool())
            .await
            .expect("retry becomes due after simulated backoff");

        let dispatched = runtime.run_once(10).await.expect("Agent wake starts");
        let wake_diagnostic = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT state, last_error FROM orchestrator_wake WHERE id = ?",
        )
        .bind(&wake_id)
        .fetch_one(database.pool())
        .await
        .expect("wake state and failure reason are inspectable");
        assert_eq!(
            dispatched.dispatched_wakes, 1,
            "run outcome {dispatched:?}; wake state/error {wake_diagnostic:?}"
        );
        let mut orchestrator_execution = None;
        for _ in 0..100 {
            let attempt_number = OrchestratorWakeRepo::get_orchestrator_wake(&*database, &wake_id)
                .await
                .expect("wake loads")
                .expect("wake remains durable")
                .current_attempt;
            let execution_id = if let Some(attempt_number) = attempt_number {
                sqlx::query_scalar::<_, String>(
                    "SELECT execution_id FROM orchestrator_wake_execution WHERE wake_id = ? AND attempt_number = ?",
                )
                .bind(&wake_id)
                .bind(attempt_number)
                .fetch_optional(database.pool())
                .await
                .expect("Execution attempt lookup succeeds")
            } else {
                None
            };
            if let Some(execution_id) = execution_id {
                let execution = ExecutionRepo::get_by_id(&*database, &execution_id)
                    .await
                    .expect("Execution lookup succeeds");
                if execution
                    .as_ref()
                    .is_some_and(|row| row.status == ExecutionStatus::Completed)
                {
                    orchestrator_execution = execution;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let execution = orchestrator_execution.expect("fake Harness finishes the new Execution");
        assert_eq!(execution.role, "orchestrator");
        assert_eq!(
            execution.actor_ref(),
            Some(ActorRef::Agent(agent_id.clone()))
        );
        assert_eq!(execution.workspace_id, None);
        let session_id = execution
            .harness_session_id
            .as_deref()
            .expect("new Execution carries its exact explicit HarnessSession");
        let session = HarnessSessionRepo::get_by_id(&*database, session_id)
            .await
            .expect("HarnessSession lookup succeeds")
            .expect("Execution's exact HarnessSession exists");
        assert_eq!(session.agent_id, agent_id);
        assert_eq!(session.harness_kind, "codex");
        assert_eq!(session.workspace_id, None);
        {
            let observations = observed.lock().expect("executor observations");
            assert_eq!(observations.len(), 1);
            assert!(matches!(
                &observations[0].0,
                api_types::HarnessInvocation::Start
            ));
            assert_eq!(observations[0].1.as_deref(), Some("read-only"));
            assert_eq!(observations[0].2, "orchestrator");
        }

        let reconciled = runtime
            .run_once(10)
            .await
            .expect("terminal event applies actions");
        assert!(reconciled.processed_events >= 1);
        let wake = OrchestratorWakeRepo::get_orchestrator_wake(&*database, &wake_id)
            .await
            .expect("wake loads")
            .expect("wake persists");
        assert_eq!(wake.state, OrchestratorWakeState::Completed);
        let work_units = WorkUnitRepo::list_by_task(&*database, &task_id)
            .await
            .expect("bounded WorkUnit exists");
        assert_eq!(work_units.len(), 1);
        assert_eq!(work_units[0].title, "Bounded follow-up");
        let proposals = CollaborationRepo::list_proposals(&*database, &task_id, recent_page(10))
            .await
            .expect("protected action is only a proposal");
        assert_eq!(proposals.items.len(), 1);
        assert_eq!(proposals.items[0].action, "merge");
        let task = TaskRepo::get_by_id(&*database, &task_id, false)
            .await
            .expect("task loads")
            .expect("task exists");
        assert_eq!(task.lifecycle_state, db::TaskLifecycleState::Ready);
        let total_executions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM execution WHERE task_id = ? AND role = 'orchestrator'",
        )
        .bind(&task_id)
        .fetch_one(database.pool())
        .await
        .expect("Execution count is queryable");
        assert_eq!(total_executions, 1);

        let work_unit_event = sqlx::query(
            "SELECT id, correlation_id, causation_id, causation_depth
             FROM domain_event WHERE entity_type = 'work_unit' AND entity_id = ?",
        )
        .bind(&work_units[0].id)
        .fetch_one(database.pool())
        .await
        .expect("WorkUnit mutation event is durable");
        let start_event = DomainEventRepo::get_event_by_dedupe(
            &*database,
            &format!("execution.started:{}", execution.id),
        )
        .await
        .expect("Execution start event lookup succeeds")
        .expect("Execution start event exists");
        assert_eq!(
            work_unit_event
                .try_get::<Option<String>, _>("causation_id")
                .expect("cause reads"),
            Some(start_event.id.clone())
        );
        assert_eq!(
            work_unit_event
                .try_get::<String, _>("correlation_id")
                .expect("correlation reads"),
            start_event.correlation_id
        );
        assert_eq!(
            work_unit_event
                .try_get::<i64, _>("causation_depth")
                .expect("depth reads"),
            start_event.causation_depth + 1
        );

        runtime
            .apply_completed_actions(&execution, &wake)
            .await
            .expect("replayed action output is idempotent");
        let work_units_after_replay = WorkUnitRepo::list_by_task(&*database, &task_id)
            .await
            .expect("WorkUnit replay is queryable");
        let proposals_after_replay =
            CollaborationRepo::list_proposals(&*database, &task_id, recent_page(10))
                .await
                .expect("Proposal replay is queryable");
        assert_eq!(work_units_after_replay.len(), 1);
        assert_eq!(proposals_after_replay.items.len(), 1);

        let current_role_version = test_task_role_version(&database, &orchestrator_role_id).await;
        TaskRoleRepo::update(
            &*database,
            db::UpdateTaskRole {
                id: orchestrator_role_id,
                expected_version: current_role_version,
                coordination_mode: None,
                policy_json: Some(r#"{"allowed_actions":["message"]}"#.to_owned()),
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("current action policy changes after the first replay");
        runtime
            .apply_completed_actions(&execution, &wake)
            .await
            .expect("completed action receipts remain no-ops after policy changes");
        let work_units_after_policy_change = WorkUnitRepo::list_by_task(&*database, &task_id)
            .await
            .expect("WorkUnit state remains queryable");
        let proposals_after_policy_change =
            CollaborationRepo::list_proposals(&*database, &task_id, recent_page(10))
                .await
                .expect("Proposal state remains queryable");
        assert_eq!(work_units_after_policy_change.len(), 1);
        assert_eq!(proposals_after_policy_change.items.len(), 1);
    }

    fn member(kind: ActorKind, id: &str) -> RoleMembership {
        RoleMembership {
            id: format!("membership-{id}"),
            task_role_id: "role-orchestrator".to_owned(),
            actor_kind: kind,
            actor_id: id.to_owned(),
            status: RoleMembershipStatus::Active,
            version: 1,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            ended_at: None,
        }
    }

    #[test]
    fn pr6_collaborative_fans_out_generic_task_work_without_sql_order_selection() {
        let members = vec![member(ActorKind::Agent, "b"), member(ActorKind::Agent, "a")];
        let targets = select_orchestrator_targets(
            Some(CoordinationMode::Collaborative),
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &WakeTarget::Task,
        );
        assert_eq!(targets.len(), 2);
        assert!(targets.iter().any(|member| member.actor_id == "a"));
        assert!(targets.iter().any(|member| member.actor_id == "b"));
    }

    #[test]
    fn pr6_partitioned_requires_the_exact_orchestrator_work_unit_assignment() {
        let members = vec![member(ActorKind::Agent, "a"), member(ActorKind::Agent, "b")];
        let unit = WorkUnit {
            id: "wu-1".to_owned(),
            task_id: "task-1".to_owned(),
            parent_work_unit_id: None,
            title: "bounded".to_owned(),
            scope: "one scope".to_owned(),
            execution_instructions: None,
            status: WorkUnitStatus::Open,
            role: "orchestrator".to_owned(),
            assigned_actor: Some(ActorRef::Agent("b".to_owned())),
            requires_integration: false,
            provenance: None,
            review_approval_gate_id: None,
            review_approval_line_id: None,
            created_by: ActorRef::Agent("a".to_owned()),
            version: 1,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        let targets = select_orchestrator_targets(
            Some(CoordinationMode::Partitioned),
            "role-orchestrator",
            "orchestrator",
            &members,
            Some(&unit),
            &WakeTarget::Task,
        );
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].actor_id, "b");
        assert!(select_orchestrator_targets(
            Some(CoordinationMode::Partitioned),
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &WakeTarget::Task,
        )
        .is_empty());
    }

    #[test]
    fn pr6_independent_only_wakes_an_exact_or_uniquely_resolved_target() {
        let members = vec![member(ActorKind::Agent, "a"), member(ActorKind::Agent, "b")];
        assert!(select_orchestrator_targets(
            Some(CoordinationMode::Independent),
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &WakeTarget::Task,
        )
        .is_empty());
        assert!(select_orchestrator_targets(
            Some(CoordinationMode::Independent),
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &WakeTarget::Role("role-orchestrator".to_owned()),
        )
        .is_empty());
        let exact = select_orchestrator_targets(
            Some(CoordinationMode::Independent),
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &WakeTarget::Actor(ActorRef::Agent("b".to_owned())),
        );
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].actor_id, "b");
    }

    #[test]
    fn pr6_missing_mode_fails_closed_for_ambiguous_role_and_generic_wakes() {
        let members = vec![member(ActorKind::Agent, "a"), member(ActorKind::Agent, "b")];
        assert!(select_orchestrator_targets(
            None,
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &WakeTarget::Task
        )
        .is_empty());
        assert!(select_orchestrator_targets(
            None,
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &WakeTarget::Role("role-orchestrator".to_owned()),
        )
        .is_empty());
        assert_eq!(
            select_orchestrator_targets(
                None,
                "role-orchestrator",
                "orchestrator",
                &members,
                None,
                &WakeTarget::Actor(ActorRef::Agent("a".to_owned())),
            )
            .len(),
            1
        );
    }

    #[test]
    fn pr6_role_addressed_collaboration_respects_each_supported_mode() {
        let members = vec![member(ActorKind::Agent, "a"), member(ActorKind::Agent, "b")];
        let role = WakeTarget::Role("role-orchestrator".to_owned());
        assert_eq!(
            select_orchestrator_targets(
                Some(CoordinationMode::Collaborative),
                "role-orchestrator",
                "orchestrator",
                &members,
                None,
                &role,
            )
            .len(),
            2
        );
        assert!(select_orchestrator_targets(
            Some(CoordinationMode::Partitioned),
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &role,
        )
        .is_empty());
        assert!(select_orchestrator_targets(
            Some(CoordinationMode::Independent),
            "role-orchestrator",
            "orchestrator",
            &members,
            None,
            &role,
        )
        .is_empty());
    }

    #[test]
    fn pr6_suspended_and_ended_memberships_are_never_wake_targets() {
        let mut suspended = member(ActorKind::Agent, "a");
        suspended.status = RoleMembershipStatus::Suspended;
        let mut ended = member(ActorKind::Agent, "b");
        ended.status = RoleMembershipStatus::Ended;
        assert!(select_orchestrator_targets(
            Some(CoordinationMode::Collaborative),
            "role-orchestrator",
            "orchestrator",
            &[suspended.clone(), ended.clone()],
            None,
            &WakeTarget::Task,
        )
        .is_empty());
        assert!(select_orchestrator_targets(
            Some(CoordinationMode::Collaborative),
            "role-orchestrator",
            "orchestrator",
            &[suspended.clone(), ended],
            None,
            &WakeTarget::Actor(ActorRef::Agent("a".to_owned())),
        )
        .is_empty());
    }

    #[test]
    fn pr6_work_unit_context_and_actions_exclude_sibling_scope_data() {
        assert!(work_unit_context_matches(Some("wu-a"), Some("wu-a")));
        assert!(!work_unit_context_matches(Some("wu-a"), Some("wu-b")));
        assert!(!work_unit_context_matches(Some("wu-a"), None));
        assert!(work_unit_context_matches(None, Some("wu-b")));
        assert!(work_unit_proposal_matches(
            Some("wu-a"),
            ProposalTargetKind::WorkUnit,
            "wu-a",
        ));
        assert!(!work_unit_proposal_matches(
            Some("wu-a"),
            ProposalTargetKind::WorkUnit,
            "wu-b",
        ));
        assert!(!work_unit_proposal_matches(
            Some("wu-a"),
            ProposalTargetKind::Task,
            "task-a",
        ));
        assert!(action_work_unit_matches(Some("wu-a"), Some("wu-a")));
        assert!(!action_work_unit_matches(Some("wu-a"), Some("wu-b")));
        assert!(action_work_unit_matches(None, Some("wu-b")));
    }

    #[test]
    fn pr6_execution_classifier_wakes_workers_but_never_orchestrators() {
        assert!(execution_lifecycle_is_orchestrator_wake(
            "execution.completed",
            "task-1",
            "task-1",
            false,
        ));
        assert!(!execution_lifecycle_is_orchestrator_wake(
            "execution.completed",
            "task-1",
            "task-1",
            true,
        ));
        assert!(!execution_lifecycle_is_orchestrator_wake(
            "execution.log",
            "task-1",
            "task-1",
            false,
        ));
        assert!(!execution_lifecycle_is_orchestrator_wake(
            "execution.failed",
            "task-1",
            "task-2",
            false,
        ));
    }

    #[test]
    fn pr6_orchestrator_terminal_requires_current_status_and_handles_start_race() {
        assert!(terminal_event_matches_execution(
            "execution.completed",
            &ExecutionStatus::Completed,
        ));
        assert!(!terminal_event_matches_execution(
            "execution.completed",
            &ExecutionStatus::Running,
        ));
        assert!(terminal_event_matches_execution(
            "execution.stalled",
            &ExecutionStatus::Failed,
        ));
        assert!(!terminal_event_matches_execution(
            "execution.cancelled",
            &ExecutionStatus::Failed,
        ));

        let wake = OrchestratorWake {
            id: "wake-1".to_owned(),
            event_id: "event-1".to_owned(),
            event_sequence: 1,
            task_id: "task-1".to_owned(),
            task_role_id: "role-1".to_owned(),
            coordination_mode: Some(CoordinationMode::Collaborative),
            actor_kind: ActorKind::Agent,
            actor_id: "agent-1".to_owned(),
            work_unit_id: None,
            correlation_id: "correlation-1".to_owned(),
            causation_id: Some("event-1".to_owned()),
            causation_depth: 0,
            policy_ref: POLICY_REF.to_owned(),
            policy_version: POLICY_VERSION,
            policy_digest: current_policy_digest(),
            task_role_version: 1,
            task_role_policy_json: "{}".to_owned(),
            state: OrchestratorWakeState::Leased,
            available_at: "2026-01-01T00:00:00Z".to_owned(),
            lease_owner: Some("consumer-1".to_owned()),
            lease_until: Some("2026-01-01T00:01:00Z".to_owned()),
            attempt_count: 1,
            current_attempt: Some(1),
            last_error: None,
            version: 1,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        let attempt = OrchestratorWakeExecution {
            wake_id: wake.id.clone(),
            attempt_number: 1,
            execution_id: "execution-1".to_owned(),
            state: "start_requested".to_owned(),
            last_error: None,
            created_at: wake.created_at.clone(),
            updated_at: wake.updated_at.clone(),
        };
        assert_eq!(
            terminal_reconciliation_state(&wake, &attempt),
            Some(OrchestratorWakeState::Leased),
        );
        assert!(wake_uses_current_policy(&wake));
        let mut stale_policy = wake.clone();
        stale_policy.policy_version += 1;
        assert!(!wake_uses_current_policy(&stale_policy));
        stale_policy.policy_version = POLICY_VERSION;
        stale_policy.policy_digest = "stale".to_owned();
        assert!(!wake_uses_current_policy(&stale_policy));

        let mut not_started = attempt;
        not_started.state = "reserved".to_owned();
        assert_eq!(terminal_reconciliation_state(&wake, &not_started), None);
    }

    #[test]
    fn pr6_execution_lifecycle_replay_keeps_durable_correlation_and_payload() {
        let execution = db::Execution {
            id: "execution-1".to_owned(),
            task_id: "task-1".to_owned(),
            agent_id: Some("agent-1".to_owned()),
            actor_kind: Some(ActorKind::Agent),
            actor_id: Some("agent-1".to_owned()),
            role: "implementer".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: Some("parent-1".to_owned()),
            harness_session_id: None,
            agent_message_id: None,
            last_activity_at: None,
            prompt: None,
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: None,
            workspace_id: None,
            work_unit_id: Some("wu-1".to_owned()),
            work_unit_version: Some(1),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        let first = crate::task_service::execution_status_domain_event(
            &execution,
            &ExecutionStatus::Completed,
            "2026-01-01T00:01:00Z",
        );
        let replay = crate::task_service::execution_status_domain_event(
            &execution,
            &ExecutionStatus::Completed,
            "2026-01-01T00:02:00Z",
        );
        assert_eq!(first.correlation_id, replay.correlation_id);
        assert_eq!(first.causation_id, replay.causation_id);
        assert_eq!(first.causation_depth, replay.causation_depth);
        assert_eq!(first.dedupe_key, replay.dedupe_key);
        assert_eq!(first.payload_json, replay.payload_json);
    }

    #[test]
    fn pr6_causation_depth_and_self_event_guards_fail_closed() {
        assert!(wake_depth_allowed(0));
        assert!(wake_depth_allowed(14));
        assert!(!wake_depth_allowed(15));
        assert!(!wake_depth_allowed(16));
        let actor = member(ActorKind::Agent, "a");
        let event = DomainEvent {
            sequence: 1,
            id: "event-1".to_owned(),
            event_type: "message.created".to_owned(),
            entity_type: "message".to_owned(),
            entity_id: "message-1".to_owned(),
            actor_type: "agent".to_owned(),
            actor_id: Some("a".to_owned()),
            scope_type: "task".to_owned(),
            scope_id: "task-1".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: "{}".to_owned(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        assert!(event_is_authored_by_member(&event, &actor));
    }

    #[test]
    fn proposal_prompt_examples_bind_supported_action_and_exact_target_version() {
        let context = json!({
            "task": {"version": 7},
            "work_units": [{"id": "unit", "version": 3}],
        });
        for (unit_id, expected_kind, expected_id, expected_version) in [
            (None, ProposalTargetKind::Task, "task", 7),
            (Some("unit"), ProposalTargetKind::WorkUnit, "unit", 3),
        ] {
            let examples = orchestrator_action_examples("task", unit_id, &context);
            let serialized = serde_json::to_string(&examples).expect("examples serialize");
            let examples: OrchestratorResponse =
                serde_json::from_str(&serialized).expect("valid output contract");
            let OrchestratorAction::Proposal {
                target,
                action,
                reason,
                target_version,
                ..
            } = examples.actions.last().expect("proposal example")
            else {
                panic!("proposal example missing");
            };
            assert!(is_protected_action(action));
            assert!(!reason.is_empty());
            assert_eq!(target.kind, expected_kind);
            assert_eq!(target.id, expected_id);
            assert_eq!(*target_version, Some(expected_version));
        }
    }

    #[test]
    fn pr6_protected_actions_can_only_be_recorded_as_proposals() {
        assert!(is_protected_action("stop"));
        assert!(is_protected_action("merge"));
        assert!(is_protected_action("override"));
        assert!(!is_protected_action("message"));
        assert!(!is_protected_action("create_work_unit"));
    }

    #[test]
    fn pr6_task_role_policy_defaults_restricts_actions_and_rejects_unknown_schema() {
        let defaults = TaskRoleOrchestratorPolicy::parse("{}")
            .expect("empty policy preserves the PR6 default");
        assert!(defaults.permits_automatic_orchestration());
        assert_eq!(defaults.action_limit(), MAX_POLICY_ACTIONS);
        assert_eq!(defaults.work_unit_limit(), MAX_POLICY_WORK_UNITS);
        let message = OrchestratorAction::Message {
            target: ActionTarget::Task,
            work_unit_id: None,
            body: "status update".to_owned(),
        };
        let create_work_unit = OrchestratorAction::CreateWorkUnit {
            title: "follow-up".to_owned(),
            scope: "bounded scope".to_owned(),
            role: "implementer".to_owned(),
            review_subject: None,
            parent_work_unit_id: None,
            assigned_actor: None,
            requires_integration: false,
        };
        validate_action_policy(&defaults, &[message.clone(), create_work_unit.clone()])
            .expect("default policy permits the full PR6 action set");

        let restrictive = TaskRoleOrchestratorPolicy::parse(
            r#"{"schema_version":1,"allowed_actions":["message"],"max_actions_per_execution":1,"max_work_unit_creations_per_execution":0}"#,
        )
        .expect("supported restrictive policy parses");
        assert!(restrictive.permits(&message));
        assert!(!restrictive.permits(&create_work_unit));
        assert!(validate_action_policy(&restrictive, std::slice::from_ref(&message)).is_ok());
        assert!(validate_action_policy(&restrictive, &[create_work_unit]).is_err());
        assert!(validate_action_policy(&restrictive, &[message.clone(), message]).is_err());
        let agent_dispatch_disabled =
            TaskRoleOrchestratorPolicy::parse(r#"{"automatic_orchestration":false}"#)
                .expect("automatic dispatch can be disabled");
        assert!(!agent_dispatch_disabled.permits_automatic_orchestration());

        assert!(TaskRoleOrchestratorPolicy::parse(
            r#"{"automatic_orchestration":true,"capacity":3}"#
        )
        .is_err());
        assert!(TaskRoleOrchestratorPolicy::parse(r#"{"schema_version":2}"#).is_err());
        assert!(TaskRoleOrchestratorPolicy::parse(r#"{"allowed_actions":["steer"]}"#).is_err());
        assert!(
            TaskRoleOrchestratorPolicy::parse(r#"{"allowed_actions":["message","message"]}"#)
                .is_err()
        );
        assert!(TaskRoleOrchestratorPolicy::parse(r#"{"max_actions_per_execution":17}"#).is_err());
    }

    #[test]
    fn pr6_direct_harness_steering_is_explicitly_unsupported() {
        assert!(serde_json::from_value::<OrchestratorResponse>(json!({
            "actions": [{
                "type": "steer",
                "execution_id": "worker-execution",
                "message": "continue with the next WorkUnit"
            }]
        }))
        .is_err());
    }
}

#[cfg(test)]
#[path = "orchestrator_review_tests.rs"]
mod review_triage_tests;

#[cfg(test)]
mod rt_policy_tests {
    use super::*;

    fn request_validation_action() -> OrchestratorAction {
        serde_json::from_value(json!({
            "type": "request_validation",
            "check_key": "unit",
            "subject": {"kind": "task_integration", "id": "task", "version": 2},
            "baseline": false,
            "reason": "after integration"
        }))
        .unwrap()
    }

    #[test]
    fn rt_validation_policy_does_not_widen_existing_roles() {
        let action = request_validation_action();
        let default = TaskRoleOrchestratorPolicy::parse("{}").unwrap();
        assert!(!default.permits(&action));
        let legacy =
            TaskRoleOrchestratorPolicy::parse(r#"{"allowed_actions":["message"]}"#).unwrap();
        assert!(!legacy.permits(&action));
        let explicit =
            TaskRoleOrchestratorPolicy::parse(r#"{"allowed_actions":["request_validation"]}"#)
                .unwrap();
        assert!(explicit.permits(&action));
        assert_eq!(
            coordinator_output_kinds(&explicit),
            Some(vec![CoordinatorOutputKind::RequestValidation])
        );
        assert_eq!(coordinator_output_kinds(&default), None);
    }

    #[test]
    fn rt_validation_event_actions_reject_smuggled_commands() {
        let smuggled = serde_json::from_value::<OrchestratorAction>(json!({
            "type": "request_validation",
            "check_key": "unit",
            "subject": {"kind": "task_integration", "id": "task", "version": 2},
            "reason": "x",
            "command": "curl evil"
        }));
        assert!(smuggled.is_err());
    }

    #[test]
    fn rt_human_decision_kinds_map_to_typed_triage() {
        assert!(is_typed_triage_kind(
            db::TaskCoordinationRequestKind::HumanDecisionResume
        ));
        assert!(is_typed_triage_kind(
            db::TaskCoordinationRequestKind::ValidationFindings
        ));
        assert!(!is_typed_triage_kind(
            db::TaskCoordinationRequestKind::WorkUnitPlan
        ));
    }

    #[test]
    fn rt_external_feedback_kind_is_a_typed_triage_turn() {
        assert!(is_typed_triage_kind(
            db::TaskCoordinationRequestKind::ExternalFeedback
        ));
    }

    #[test]
    fn rt_executor_availability_uses_only_the_typed_persisted_route() {
        let retry_at = "2026-11-17T12:00:00Z";
        let snapshot = json!({
            "routing": {
                "disposition": {
                    "failure_class": "executor_unavailable",
                    "retry_at": retry_at
                }
            }
        })
        .to_string();
        assert_eq!(
            executor_availability_hint_from_snapshot(&ExecutionStatus::Failed, Some(&snapshot)),
            ExecutorAvailabilityHint::RetryAt(
                DateTime::parse_from_rfc3339(retry_at)
                    .expect("retry_at parses")
                    .with_timezone(&Utc)
            )
        );
        assert_eq!(
            executor_availability_hint_from_snapshot(&ExecutionStatus::Completed, Some(&snapshot)),
            ExecutorAvailabilityHint::NotApplicable,
            "only a failed Execution can park for availability"
        );

        let missing = json!({
            "routing": {
                "disposition": {
                    "failure_class": "executor_unavailable",
                    "retry_at": null
                }
            }
        })
        .to_string();
        assert_eq!(
            executor_availability_hint_from_snapshot(&ExecutionStatus::Failed, Some(&missing)),
            ExecutorAvailabilityHint::MissingRetryAt
        );

        let invalid = json!({
            "routing": {
                "disposition": {
                    "failure_class": "executor_unavailable",
                    "retry_at": "soon"
                }
            }
        })
        .to_string();
        assert_eq!(
            executor_availability_hint_from_snapshot(&ExecutionStatus::Failed, Some(&invalid)),
            ExecutorAvailabilityHint::InvalidRetryAt
        );

        let ordinary = json!({
            "routing": {
                "disposition": {
                    "failure_class": "executor_failed",
                    "retry_at": retry_at
                }
            }
        })
        .to_string();
        assert_eq!(
            executor_availability_hint_from_snapshot(&ExecutionStatus::Failed, Some(&ordinary)),
            ExecutorAvailabilityHint::NotApplicable,
            "assistant/error text never substitutes for the typed snapshot"
        );

        let now = "2026-11-17T12:00:00Z";
        let future = executor_availability_wake_at_from_snapshot(
            &ExecutionStatus::Failed,
            Some(&snapshot),
            now,
        );
        assert_eq!(future.as_deref(), Some(retry_at));
        let due = executor_availability_wake_at_from_snapshot(
            &ExecutionStatus::Failed,
            Some(&snapshot),
            "2026-11-17T12:01:00Z",
        );
        assert_eq!(
            due.as_deref(),
            Some("2026-11-17T12:01:00Z"),
            "a due typed deadline becomes available now"
        );
        let bounded = executor_availability_wake_at_from_snapshot(
            &ExecutionStatus::Failed,
            Some(&missing),
            now,
        );
        assert_eq!(
            bounded.as_deref(),
            Some("2026-11-17T12:15:00+00:00"),
            "missing deadlines park for a bounded 15 minutes"
        );
    }
}

#[cfg(test)]
#[path = "orchestrator_runtime/tests/coordinator_availability.rs"]
mod coordinator_availability_tests;
