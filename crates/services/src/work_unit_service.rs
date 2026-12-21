mod human_review;
mod integration_recovery;
pub(crate) mod range_review;
mod range_review_dispatch;

use std::{path::Path, path::PathBuf, sync::Arc};

use db::{
    new_uuid_v4, now_rfc3339, ActorRef, AddWorkUnitDependency, AgentRepo, AllocateWorkUnit,
    CreateDomainEvent, CreateExecution, CreateWorkUnit, CreateWorkUnitExecution,
    CreateWorkUnitIntegration, CreateWorkUnitRepositoryIntegration, CreateWorkUnitReviewSubject,
    Execution, ExecutionRepo, ExecutionStatus, RecordWorkUnitIntegration, RepoRepo, SqliteDb, Task,
    TaskRepo, TaskRepositoryRole, TaskRepositorySetRepo, TransitionWorkUnit, UpdateWorkUnit,
    WorkUnit, WorkUnitDependency, WorkUnitExecutionRepo, WorkUnitIntegration,
    WorkUnitIntegrationOutcome, WorkUnitProvenance, WorkUnitRepo, WorkUnitRepositoryIntegration,
    WorkUnitRepositoryIntegrationOutcome, WorkUnitRepositoryIntegrationRepo, WorkUnitStatus,
    WorkUnitWorkspaceRepo, Workspace, WorkspaceGroup, WorkspaceRepo, WorkspaceScopeKind,
    WorkspaceStatus,
};
use events::EventBus;
use sha2::{Digest, Sha256};
use sqlx::Row;
use uuid::Uuid;
use workspace::{RepoCacheLockManager, WorkspaceManager};

use crate::{
    collaboration_service::{CollaborationActorSource, CollaborationService},
    domain_event_service::DomainEventService,
    task_integration_operation::TaskIntegrationOperationManager,
    task_service::workspace::{prepare_integration_workspace_for_repository, resolve_repo_source},
    workspace_execution_lock::WorkspaceExecutionLockManager,
    Result, ServiceError,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkUnitReadiness {
    pub runnable: bool,
    pub ready_for_allocation: bool,
    pub active_execution_ids: Vec<String>,
    pub unsatisfied_dependency_ids: Vec<String>,
    pub dependencies: Vec<WorkUnitDependency>,
    pub awaiting_integration: bool,
    pub awaiting_acceptance: bool,
    pub awaiting_review_approval: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkUnitIntegrationBatch {
    pub task_id: String,
    pub work_unit_id: String,
    pub repository_revision: i64,
    pub items: Vec<RepositoryIntegrationResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryIntegrationResult {
    pub repo_id: String,
    pub integration_id: String,
    pub source_sha: String,
    pub before_sha: Option<String>,
    pub after_sha: Option<String>,
    pub outcome: String,
}

#[derive(Debug)]
struct PreparedRepositoryIntegration {
    repo_id: String,
    source_workspace: Workspace,
    source_sha: String,
    target_workspace: Workspace,
    base_sha: Option<String>,
}

#[derive(Debug, Clone)]
struct WorkspaceGroupMember {
    repo: db::Repo,
    role: db::TaskRepositoryRole,
    base_sha: String,
    read_only: bool,
}

#[derive(Debug, Clone)]
pub struct CreateWorkUnitInput {
    pub task_id: String,
    pub title: String,
    pub scope: String,
    pub execution_instructions: Option<String>,
    pub role: String,
    pub parent_work_unit_id: Option<String>,
    pub assigned_actor: Option<ActorRef>,
    pub requires_integration: bool,
    pub provenance: Option<WorkUnitProvenance>,
    /// Exact reviewed WorkUnit for a reviewer role. The result version is
    /// derived from durable state and remains pending until acceptance.
    pub review_subject: Option<String>,
    pub artifact_inputs: Vec<String>,
    pub review_approval: Option<api_types::WorkUnitReviewApprovalRequest>,
}

#[derive(Clone)]
pub struct WorkUnitService {
    db: Arc<SqliteDb>,
    event_bus: Arc<EventBus>,
    collaboration: CollaborationService,
    domain_events: DomainEventService,
    workspace_root: PathBuf,
    repo_cache_locks: Arc<RepoCacheLockManager>,
    integration_locks: Arc<WorkspaceExecutionLockManager>,
    integration_operations: TaskIntegrationOperationManager,
}

impl WorkUnitService {
    pub fn new(
        db: Arc<SqliteDb>,
        event_bus: Arc<EventBus>,
        workspace_root: PathBuf,
        repo_cache_locks: Arc<RepoCacheLockManager>,
        integration_locks: Arc<WorkspaceExecutionLockManager>,
    ) -> Self {
        let integration_operations =
            TaskIntegrationOperationManager::new(Arc::clone(&db), workspace_root.clone());
        Self {
            collaboration: CollaborationService::new(Arc::clone(&db), Arc::clone(&event_bus)),
            domain_events: DomainEventService::new(Arc::clone(&db), Arc::clone(&event_bus)),
            event_bus: Arc::clone(&event_bus),
            db,
            workspace_root,
            repo_cache_locks,
            integration_locks,
            integration_operations,
        }
    }

    pub async fn create(
        &self,
        source: CollaborationActorSource,
        input: CreateWorkUnitInput,
    ) -> Result<WorkUnit> {
        self.create_with_repository_ids(source, input, Vec::new())
            .await
    }

    pub async fn create_with_repository_ids(
        &self,
        source: CollaborationActorSource,
        input: CreateWorkUnitInput,
        repository_ids: Vec<String>,
    ) -> Result<WorkUnit> {
        self.create_with_request_digest(source, input, new_uuid_v4(), None, repository_ids)
            .await
    }

    /// Create or replay a WorkUnit by a caller-scoped idempotency key.
    ///
    /// The deterministic UUID is derived from the authenticated source, Task,
    /// and key. `create_with_id` then compares the complete requested intent
    /// against an existing row and returns a conflict if the key was reused
    /// with different content.
    pub async fn create_idempotent(
        &self,
        source: CollaborationActorSource,
        input: CreateWorkUnitInput,
        idempotency_key: &str,
    ) -> Result<WorkUnit> {
        self.create_idempotent_with_repository_ids(source, input, idempotency_key, Vec::new())
            .await
    }

    pub async fn create_idempotent_with_repository_ids(
        &self,
        source: CollaborationActorSource,
        input: CreateWorkUnitInput,
        idempotency_key: &str,
        repository_ids: Vec<String>,
    ) -> Result<WorkUnit> {
        if idempotency_key.trim().is_empty() {
            return Err(invalid("WorkUnit idempotency key must not be empty"));
        }
        let source_identity = match &source {
            CollaborationActorSource::Human(id) => format!("human:{id}"),
            CollaborationActorSource::Execution(id) => format!("execution:{id}"),
            CollaborationActorSource::ProjectCopilot(run_id) => {
                format!("project_copilot:{run_id}")
            }
        };
        let mut hasher = Sha256::new();
        for component in [
            "forge.work-unit.create.v1".as_bytes(),
            source_identity.as_bytes(),
            input.task_id.as_bytes(),
            idempotency_key.as_bytes(),
        ] {
            hasher.update((component.len() as u64).to_be_bytes());
            hasher.update(component);
        }
        let digest = hasher.finalize();
        let mut id_bytes = [0_u8; 16];
        id_bytes.copy_from_slice(&digest[..16]);
        // UUIDv8 reserves the version and variant bits for this stable,
        // domain-separated SHA-256 identifier.
        id_bytes[6] = (id_bytes[6] & 0x0f) | 0x80;
        id_bytes[8] = (id_bytes[8] & 0x3f) | 0x80;
        let intent = serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "source": source_identity,
            "task_id": input.task_id,
            "title": input.title,
            "scope": input.scope,
            "execution_instructions": input.execution_instructions,
            "role": input.role,
            "parent_work_unit_id": input.parent_work_unit_id,
            "assigned_actor": input.assigned_actor,
            "requires_integration": input.requires_integration,
            "provenance": work_unit_provenance_intent(input.provenance.as_ref()),
            "review_subject": input.review_subject,
            "artifact_inputs": input.artifact_inputs,
            "review_approval": input.review_approval,
            "repository_ids": repository_ids,
        }))
        .map_err(|_| invalid("WorkUnit request could not be encoded"))?;
        let request_digest = hex::encode(Sha256::digest(intent));
        self.create_with_request_digest(
            source,
            input,
            Uuid::from_bytes(id_bytes).to_string(),
            Some(request_digest),
            repository_ids,
        )
        .await
    }

    pub(crate) async fn create_with_id(
        &self,
        source: CollaborationActorSource,
        input: CreateWorkUnitInput,
        id: String,
    ) -> Result<WorkUnit> {
        self.create_with_request_digest(source, input, id, None, Vec::new())
            .await
    }

    async fn create_with_request_digest(
        &self,
        source: CollaborationActorSource,
        input: CreateWorkUnitInput,
        id: String,
        request_digest: Option<String>,
        repository_ids: Vec<String>,
    ) -> Result<WorkUnit> {
        let requested_input = input.clone();
        let CreateWorkUnitInput {
            task_id,
            title,
            scope,
            execution_instructions,
            role,
            parent_work_unit_id,
            assigned_actor,
            requires_integration,
            provenance,
            review_subject,
            artifact_inputs,
            review_approval,
        } = input;
        let (task, actor) = self
            .collaboration
            .authorize_mutation_source(&task_id, &source)
            .await?;
        validate_work_unit_repository_ids(&self.db, &task.id, &repository_ids).await?;
        if let Some(existing) = self
            .existing_work_unit_for_create(&id, &actor, &requested_input, request_digest.as_deref())
            .await?
        {
            return Ok(existing);
        }
        if requires_integration && task.repo_id.is_none() {
            return Err(invalid(
                "repository WorkUnit requires a repository-bound Task",
            ));
        }
        if let Some(parent_id) = parent_work_unit_id.as_deref() {
            self.ensure_work_unit_in_task(&task, parent_id).await?;
        }
        let role = db::canonical_task_role_name(&role)
            .ok_or_else(|| invalid("WorkUnit role is not a TaskRole"))?;
        let role_record = db::TaskRoleRepo::get_by_task_and_role(&*self.db, &task.id, &role)
            .await?
            .ok_or_else(|| invalid("WorkUnit requires an existing TaskRole"))?;
        let formal_review = crate::role_capabilities::current_task_role_has_capability(
            &self.db,
            &role_record.id,
            api_types::TaskRoleCapability::FormalReview,
        )
        .await?;
        if formal_review != review_subject.is_some() {
            return Err(invalid(if formal_review {
                "formal_review WorkUnit requires an exact reviewed WorkUnit subject"
            } else {
                "review_subject requires a TaskRole with formal_review capability"
            }));
        }
        if let Some(approval) = review_approval.as_ref() {
            if !matches!(&source, CollaborationActorSource::Human(_)) {
                return Err(ServiceError::AuthorizationDenied {
                    message: "only a Human may require review approval for a consumer WorkUnit"
                        .to_owned(),
                });
            }
            let gate = db::GateRepo::get_gate(&*self.db, &approval.gate_id)
                .await?
                .filter(|gate| gate.task_id == task.id)
                .ok_or_else(|| not_found("gate", approval.gate_id.clone()))?;
            let revision = gate.active_policy_revision.ok_or_else(|| {
                invalid("review approval requires an active Gate policy revision")
            })?;
            let policy = db::GateRepo::get_gate_policy_revision(&*self.db, &gate.id, revision)
                .await?
                .ok_or_else(|| invalid("review approval Gate policy revision is missing"))?;
            let policy: crate::gate_engine::GatePolicyDocument =
                serde_json::from_str(&policy.policy_json).map_err(|_| {
                    invalid("review approval Gate policy is not valid current policy JSON")
                })?;
            if policy
                .review
                .as_ref()
                .and_then(|review| review.review_line_id.as_deref())
                != Some(approval.review_line_id.as_str())
            {
                return Err(invalid(
                    "review approval Gate must be bound to the selected exact review line",
                ));
            }
            let line_task: Option<String> =
                sqlx::query_scalar("SELECT task_id FROM work_unit_review_line WHERE id = ?")
                    .bind(&approval.review_line_id)
                    .fetch_optional(self.db.pool())
                    .await?;
            if line_task.as_deref() != Some(task.id.as_str()) {
                return Err(not_found("review line", approval.review_line_id.clone()));
            }
        }
        let mut distinct_artifact_inputs = std::collections::BTreeSet::new();
        if artifact_inputs
            .iter()
            .any(|id| !distinct_artifact_inputs.insert(id))
        {
            return Err(invalid(
                "WorkUnit Artifact inputs must not contain duplicate IDs",
            ));
        }
        let _integration_guard = self
            .integration_locks
            .acquire(&format!("task-integration:{}", task.id))
            .await;
        let operation = self
            .integration_operations
            .acquire(
                &task.id,
                db::TaskIntegrationOperationKind::WorkUnitCreate,
                &new_uuid_v4(),
            )
            .await?;
        let result = async {
        // A second caller can pass the initial lookup before the first caller
        // commits. Recheck after acquiring the Task's serialized operation so
        // the same idempotency key replays instead of hitting the unique ID.
        if let Some(existing) = self
            .existing_work_unit_for_create(
                &id,
                &actor,
                &requested_input,
                request_digest.as_deref(),
            )
            .await?
        {
            return Ok(existing);
        }
        let legacy_authority_active: i64 = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM execution e
                 WHERE e.task_id = ? AND e.status = 'running' AND e.work_unit_id IS NULL
             ) OR EXISTS(
                 SELECT 1 FROM workspace_lease l
                 WHERE l.task_id = ? AND l.status = 'active' AND l.work_unit_id IS NULL
             ) OR EXISTS(
                 SELECT 1 FROM task_terminal_session s
                 JOIN workspace_scope ws ON ws.workspace_id = s.workspace_id
                 WHERE s.task_id = ? AND s.status IN ('starting', 'running')
                   AND ws.scope_kind = 'integration'
             )",
        )
        .bind(&task.id)
        .bind(&task.id)
        .bind(&task.id)
        .fetch_one(self.db.pool())
        .await?;
        if legacy_authority_active != 0 {
            return Err(ServiceError::Coordination {
                code: "coordination.turn_running",
                message: "a Task-scoped coordination turn or workspace authority is still active; retry after it finishes"
                    .to_owned(),
            });
        }
        for integration_workspace in
            WorkspaceRepo::list_integrations_by_task(&*self.db, &task.id).await?
        {
            if integration_workspace.status == WorkspaceStatus::Cleaning {
                return Err(invalid(
                    "a Task repository integration Workspace is being cleaned and cannot be adopted by WorkUnits",
                ));
            }
            if integration_workspace.cleanup_after.is_some() {
                WorkspaceRepo::set_cleanup_after(
                    &*self.db,
                    &integration_workspace.id,
                    None,
                    &now_rfc3339(),
                )
                .await?;
            }
        }
        if let Some(provenance) = provenance.as_ref() {
            match provenance {
                WorkUnitProvenance::Actor(actor) => {
                    let exists = match actor {
                        ActorRef::Human(id) => {
                            db::UserRepo::get_user_by_id(&*self.db, id).await?.is_some()
                        }
                        ActorRef::Agent(id) => {
                            AgentRepo::get_by_id(&*self.db, id).await?.is_some()
                        }
                    };
                    if !exists {
                        return Err(invalid("Actor provenance must reference an existing Actor"));
                    }
                }
                WorkUnitProvenance::WorkUnit(id) => {
                    self.ensure_work_unit_in_task(&task, id).await?;
                }
                WorkUnitProvenance::Artifact(id) => {
                    let artifact_task = db::CollaborationRepo::get_artifact_task_id(&*self.db, id)
                        .await?
                        .ok_or_else(|| not_found("artifact", id))?;
                    if artifact_task != task.id {
                        return Err(not_found("artifact", id));
                    }
                }
                WorkUnitProvenance::External(_) => {}
                WorkUnitProvenance::LegacyActor(_) => {
                    return Err(invalid(
                        "unresolved historical Actor provenance cannot be written",
                    ));
                }
            }
        }
        let now = now_rfc3339();
        let mut event_payload = serde_json::json!({
            "task_id": task.id,
            "work_unit_id": id,
            "version": 1,
            "status": "open"
        });
        if let Some(request_digest) = request_digest.as_deref() {
            event_payload["idempotency_request_digest"] = serde_json::json!(request_digest);
        }
        let mut event = self.event(
            "work_unit.created",
            "work_unit",
            &id,
            &task,
            &actor,
            event_payload,
            &now,
            &source,
        );
        if let CollaborationActorSource::Execution(execution_id) = &source {
            let execution = ExecutionRepo::get_by_id(&*self.db, execution_id)
                .await?
                .ok_or_else(|| not_found("execution", execution_id.clone()))?;
            if execution.task_id != task.id || execution.actor_ref() != Some(actor.clone()) {
                return Err(ServiceError::AuthorizationDenied {
                    message: "WorkUnit action source does not match its exact Task Actor".to_owned(),
                });
            }
            if crate::role_capabilities::execution_has_capability(
                &self.db,
                &execution.id,
                api_types::TaskRoleCapability::Orchestration,
            )
            .await?
            {
                let start_event = db::DomainEventRepo::get_event_by_dedupe(
                    &*self.db,
                    &format!("execution.started:{}", execution.id),
                )
                .await?
                .filter(|event| {
                    event.entity_type == "execution"
                        && event.entity_id == execution.id
                        && event.scope_type == "task"
                        && event.scope_id == task.id
                })
                .ok_or_else(|| invalid("orchestrator WorkUnit action has no durable Execution start event"))?;
                let causation_depth = start_event.causation_depth.saturating_add(1);
                if causation_depth > 16 {
                    return Err(invalid("orchestrator WorkUnit action exceeds causation depth limit"));
                }
                event.correlation_id = start_event.correlation_id;
                event.causation_id = Some(start_event.id);
                event.causation_depth = causation_depth;
            }
        }
        let task_id = task.id.clone();
        let work_unit_input = CreateWorkUnit {
                id,
                task_id: task_id.clone(),
                repository_ids,
                parent_work_unit_id,
                title,
                scope,
                execution_instructions,
                role,
                assigned_actor,
                requires_integration,
                provenance,
                artifact_input_ids: artifact_inputs,
                review_approval_gate_id: review_approval.as_ref().map(|approval| approval.gate_id.clone()),
                review_approval_line_id: review_approval.as_ref().map(|approval| approval.review_line_id.clone()),
                created_by: actor,
                created_at: now.clone(),
            };
        let review_work_unit_id = work_unit_input.id.clone();
        let write = if let Some(reviewed_work_unit_id) = review_subject {
            let reviewed = WorkUnitRepo::get_by_id(&*self.db, &reviewed_work_unit_id)
                .await?
                .filter(|reviewed| reviewed.task_id == task.id)
                .ok_or_else(|| not_found("work_unit", reviewed_work_unit_id.clone()))?;
            if reviewed.id == work_unit_input.id || reviewed.status == WorkUnitStatus::Cancelled {
                return Err(invalid("review subject must be a different non-cancelled WorkUnit"));
            }
            let (reviewed_work_unit_version, result_execution_id, result_artifact_id,
                result_commit_sha, result_workspace_id, workspace_snapshot_digest) =
                if reviewed.status == WorkUnitStatus::Completed {
                    let result_version = reviewed.version.checked_sub(1).ok_or_else(|| {
                        invalid("completed review subject has no prior admitted version")
                    })?;
                    let execution_id: Option<String> = sqlx::query_scalar(
                        "SELECT id FROM execution WHERE task_id = ? AND work_unit_id = ?
                           AND work_unit_version = ? AND status = 'completed'
                         ORDER BY created_at DESC, id DESC LIMIT 1",
                    )
                    .bind(&task.id)
                    .bind(&reviewed.id)
                    .bind(result_version)
                    .fetch_optional(self.db.pool())
                    .await?;
                    let execution_id = execution_id.ok_or_else(|| {
                        invalid("completed review subject has no exact completed Execution")
                    })?;
                    let execution = ExecutionRepo::get_by_id(&*self.db, &execution_id)
                        .await?
                        .ok_or_else(|| not_found("execution", execution_id.clone()))?;
                    let result_artifact_id: Option<String> = sqlx::query_scalar(
                        "SELECT p.artifact_id FROM artifact_execution_producer p
                         JOIN artifact a ON a.id = p.artifact_id AND a.task_id = p.task_id
                         WHERE p.execution_id = ? AND p.task_id = ?
                         ORDER BY CASE WHEN a.kind = 'review_report' THEN 0 WHEN a.kind = 'summary' THEN 1 ELSE 2 END,
                                  p.artifact_id LIMIT 1",
                    )
                    .bind(&execution.id)
                    .bind(&task.id)
                    .fetch_optional(self.db.pool())
                    .await?;
                    let digest = if let Some(workspace_id) = execution.workspace_id.as_deref() {
                        let workspace = WorkspaceRepo::get_by_id(&*self.db, workspace_id)
                            .await?
                            .ok_or_else(|| not_found("workspace", workspace_id))?;
                        let workspace_scope = WorkUnitWorkspaceRepo::get_scope_by_id(
                            &*self.db,
                            workspace_id,
                        )
                        .await?
                        .ok_or_else(|| not_found("workspace", workspace_id))?;
                        if workspace.task_id != task.id
                            || workspace.status != WorkspaceStatus::Ready
                            || workspace_scope.task_id != task.id
                            || workspace_scope.kind != WorkspaceScopeKind::WorkUnit
                            || workspace_scope.work_unit_id.as_deref() != Some(reviewed.id.as_str())
                        {
                            return Err(invalid(
                                "completed review subject Workspace is not the exact ready WorkUnit Workspace",
                            ));
                        }
                        let live_head = git::get_current_sha(Path::new(&workspace.worktree_path)).await?;
                        if execution.after_sha.as_deref() != Some(live_head.as_str()) {
                            return Err(invalid(
                                "completed review subject Workspace no longer matches its exact Execution commit",
                            ));
                        }
                        Some(crate::ValidationService::snapshot_digest(&workspace.worktree_path).await?)
                    } else {
                        None
                    };
                    (Some(result_version), Some(execution.id), result_artifact_id, execution.after_sha,
                        execution.workspace_id, digest)
                } else {
                    (None, None, None, None, None, None)
                };
            let (manifest_json, manifest_digest) = if let (Some(result_execution_id), Some(result_artifact_id)) = (
                result_execution_id.as_deref(),
                result_artifact_id.as_deref(),
            ) {
                let reviewed_work_unit_version = reviewed_work_unit_version.ok_or_else(|| {
                    invalid("reviewed delivery Artifact has no exact WorkUnit result version")
                })?;
                let delivery = db::CollaborationRepo::get_artifact(&*self.db, result_artifact_id)
                    .await?
                    .ok_or_else(|| not_found("artifact", result_artifact_id))?;
                let delivery_digest = delivery
                    .digest
                    .as_deref()
                    .filter(|digest| !digest.trim().is_empty())
                    .ok_or_else(|| invalid("reviewed delivery Artifact requires an exact digest"))?;
                let source_artifacts = sqlx::query(
                    "SELECT artifact_id, artifact_digest, producer_execution_id
                     FROM work_unit_artifact_input WHERE work_unit_id = ? AND task_id = ?
                     ORDER BY artifact_id",
                )
                .bind(&reviewed.id)
                .bind(&task.id)
                .fetch_all(self.db.pool())
                .await?
                .into_iter()
                .map(|row| {
                    Ok(serde_json::json!({
                        "artifact_id": row.try_get::<String, _>("artifact_id")?,
                        "digest": row.try_get::<String, _>("artifact_digest")?,
                        "producer_execution_id": row.try_get::<String, _>("producer_execution_id")?,
                    }))
                })
                .collect::<Result<Vec<_>>>()?;
                let manifest = serde_json::json!({
                    "schema_version": 1,
                    "task_id": task.id,
                    "work_unit_id": reviewed.id,
                    "work_unit_version": reviewed_work_unit_version,
                    "result_execution_id": result_execution_id,
                    "source_artifacts": source_artifacts,
                    "delivery_artifact": {
                        "artifact_id": result_artifact_id,
                        "digest": delivery_digest,
                        "producer_execution_id": result_execution_id,
                    },
                });
                let manifest_json = manifest.to_string();
                let manifest_digest = hex::encode(Sha256::digest(manifest_json.as_bytes()));
                (Some(manifest_json), Some(manifest_digest))
            } else {
                let has_artifact_inputs: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM work_unit_artifact_input WHERE work_unit_id = ? AND task_id = ?)",
                )
                .bind(&reviewed.id)
                .bind(&task.id)
                .fetch_one(self.db.pool())
                .await?;
                if has_artifact_inputs {
                    return Err(invalid("a package WorkUnit with pinned Artifact inputs must produce a selected delivery Artifact before review"));
                }
                (None, None)
            };
            let repository_subjects = if !reviewed.requires_integration {
                Vec::new()
            } else if let Some(result_execution_id) =
                result_execution_id.as_deref()
            {
                ExecutionRepo::list_repository_results(&*self.db, result_execution_id)
                    .await?
                    .into_iter()
                    .map(|result| db::WorkUnitReviewSubjectRepository {
                        review_work_unit_id: review_work_unit_id.clone(),
                        task_id: task.id.clone(),
                        repo_id: result.repo_id,
                        reviewed_work_unit_id: reviewed.id.clone(),
                        reviewed_work_unit_version,
                        result_execution_id: Some(result.execution_id),
                        result_artifact_id: result_artifact_id.clone(),
                        result_commit_sha: result.after_sha,
                        result_workspace_id: Some(result.workspace_id),
                        workspace_snapshot_digest: result.snapshot_digest,
                        created_at: now.clone(),
                    })
                    .collect::<Vec<_>>()
            } else {
                let task_repositories = TaskRepo::list_repositories(&*self.db, &task.id).await?;
                let selected_repository_ids =
                    WorkUnitRepo::list_repository_ids(&*self.db, &reviewed.id).await?;
                task_repositories
                    .into_iter()
                    .filter(|repository| {
                        matches!(
                            repository.role,
                            db::TaskRepositoryRole::Primary | db::TaskRepositoryRole::Affected
                        ) && (selected_repository_ids.is_empty()
                            || selected_repository_ids.contains(&repository.repo_id))
                    })
                    .map(|repository| db::WorkUnitReviewSubjectRepository {
                        review_work_unit_id: review_work_unit_id.clone(),
                        task_id: task.id.clone(),
                        repo_id: repository.repo_id,
                        reviewed_work_unit_id: reviewed.id.clone(),
                        reviewed_work_unit_version: None,
                        result_execution_id: None,
                        result_artifact_id: None,
                        result_commit_sha: None,
                        result_workspace_id: None,
                        workspace_snapshot_digest: None,
                        created_at: now.clone(),
                    })
                    .collect::<Vec<_>>()
            };
            WorkUnitRepo::create_with_review_subject_repositories(
                &*self.db,
                work_unit_input,
                CreateWorkUnitReviewSubject {
                    review_work_unit_id,
                    task_id,
                    reviewed_work_unit_id: reviewed.id,
                    reviewed_work_unit_version,
                    result_execution_id,
                    result_artifact_id,
                    result_commit_sha,
                    result_workspace_id,
                    workspace_snapshot_digest,
                    manifest_json,
                    manifest_digest,
                    created_at: now,
                },
                &repository_subjects,
                event,
            )
            .await?
        } else {
            WorkUnitRepo::create(&*self.db, work_unit_input, event).await?
        };
        self.domain_events.publish_committed(&write.event);
        Ok(write.record)
        }
        .await;
        let finish_result = operation
            .finish(if result.is_ok() {
                db::TaskIntegrationOperationStatus::Succeeded
            } else {
                db::TaskIntegrationOperationStatus::Failed
            })
            .await;
        match (result, finish_result) {
            (Ok(unit), Ok(_)) => Ok(unit),
            (Ok(_), Err(error)) => Err(error),
            (Err(error), _) => Err(error),
        }
    }

    async fn existing_work_unit_for_create(
        &self,
        id: &str,
        actor: &ActorRef,
        input: &CreateWorkUnitInput,
        request_digest: Option<&str>,
    ) -> Result<Option<WorkUnit>> {
        let Some(existing) = WorkUnitRepo::get_by_id(&*self.db, id).await? else {
            return Ok(None);
        };
        let matches_intent = if let Some(request_digest) = request_digest {
            if existing.task_id != input.task_id || &existing.created_by != actor {
                false
            } else {
                let stored_digest: Option<Option<String>> = sqlx::query_scalar(
                    "SELECT json_extract(payload_json, '$.idempotency_request_digest')
                     FROM domain_event
                     WHERE event_type = 'work_unit.created'
                       AND entity_type = 'work_unit' AND entity_id = ?
                     ORDER BY sequence DESC LIMIT 1",
                )
                .bind(id)
                .fetch_optional(self.db.pool())
                .await?;
                stored_digest.flatten().as_deref() == Some(request_digest)
            }
        } else {
            existing.task_id == input.task_id
                && existing.title == input.title
                && existing.scope == input.scope
                && existing.role == input.role
                && existing.parent_work_unit_id == input.parent_work_unit_id
                && existing.assigned_actor == input.assigned_actor
                && existing.requires_integration == input.requires_integration
                && existing.provenance == input.provenance
                && &existing.created_by == actor
        };
        if matches_intent {
            Ok(Some(existing))
        } else {
            Err(ServiceError::conflict(
                "WorkUnit idempotency key conflicts with an existing record",
            ))
        }
    }

    pub async fn get(
        &self,
        source: CollaborationActorSource,
        work_unit_id: &str,
    ) -> Result<WorkUnit> {
        let task_id = WorkUnitRepo::get_task_id(&*self.db, work_unit_id)
            .await?
            .ok_or_else(|| not_found("work_unit", work_unit_id))?;
        self.collaboration
            .authorize_source(&task_id, &source)
            .await
            .map_err(|_| not_found("work_unit", work_unit_id))?;
        WorkUnitRepo::get_by_id(&*self.db, work_unit_id)
            .await?
            .ok_or_else(|| not_found("work_unit", work_unit_id))
    }

    pub async fn artifact_package(
        &self,
        source: CollaborationActorSource,
        work_unit_id: &str,
    ) -> Result<api_types::WorkUnitArtifactPackageResponse> {
        self.get(source, work_unit_id).await?;
        let input_rows = sqlx::query(
            "SELECT artifact_id, artifact_digest, producer_execution_id, created_at
             FROM work_unit_artifact_input WHERE work_unit_id = ? ORDER BY artifact_id",
        )
        .bind(work_unit_id)
        .fetch_all(self.db.pool())
        .await?;
        let inputs = input_rows
            .into_iter()
            .map(|row| {
                Ok(api_types::WorkUnitArtifactInputResponse {
                    artifact_id: row.try_get("artifact_id")?,
                    digest: row.try_get("artifact_digest")?,
                    producer_execution_id: row.try_get("producer_execution_id")?,
                    created_at: row.try_get("created_at")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        let manifest_rows = sqlx::query(
            "SELECT id, task_id, work_unit_id, work_unit_version, execution_id,
                    delivery_artifact_id, delivery_artifact_digest, manifest_json,
                    manifest_digest, created_at
             FROM work_unit_artifact_manifest
             WHERE work_unit_id = ? ORDER BY created_at, id",
        )
        .bind(work_unit_id)
        .fetch_all(self.db.pool())
        .await?;
        let manifests = manifest_rows
            .into_iter()
            .map(|row| {
                let manifest_json: String = row.try_get("manifest_json")?;
                let manifest = serde_json::from_str(&manifest_json).map_err(|error| {
                    ServiceError::Domain(format!("stored Artifact manifest is invalid: {error}"))
                })?;
                Ok(api_types::WorkUnitArtifactManifestResponse {
                    id: row.try_get("id")?,
                    task_id: row.try_get("task_id")?,
                    work_unit_id: row.try_get("work_unit_id")?,
                    work_unit_version: row.try_get("work_unit_version")?,
                    result_execution_id: row.try_get("execution_id")?,
                    delivery_artifact_id: row.try_get("delivery_artifact_id")?,
                    delivery_artifact_digest: row.try_get("delivery_artifact_digest")?,
                    manifest,
                    manifest_digest: row.try_get("manifest_digest")?,
                    created_at: row.try_get("created_at")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        Ok(api_types::WorkUnitArtifactPackageResponse {
            work_unit_id: work_unit_id.to_owned(),
            inputs,
            manifests,
        })
    }

    pub async fn list(
        &self,
        source: CollaborationActorSource,
        task_id: &str,
    ) -> Result<Vec<WorkUnit>> {
        self.collaboration
            .authorize_source(task_id, &source)
            .await?;
        Ok(WorkUnitRepo::list_by_task(&*self.db, task_id).await?)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update(
        &self,
        source: CollaborationActorSource,
        id: &str,
        expected_version: i64,
        title: Option<String>,
        scope: Option<String>,
        execution_instructions: Option<Option<String>>,
        requires_integration: Option<bool>,
    ) -> Result<WorkUnit> {
        let (task, actor) = self.authorize_work_unit(&source, id).await?;
        let unit = WorkUnitRepo::get_by_id(&*self.db, id)
            .await?
            .ok_or_else(|| not_found("work_unit", id))?;
        if unit.version != expected_version {
            return Err(db::DbError::VersionConflict.into());
        }
        if requires_integration.is_some_and(|next| next != unit.requires_integration)
            && (!WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, id)
                .await?
                .is_empty()
                || sqlx::query_scalar::<_, i64>(
                    "SELECT EXISTS(SELECT 1 FROM execution WHERE work_unit_id = ?)",
                )
                .bind(id)
                .fetch_one(self.db.pool())
                .await?
                    != 0)
        {
            return Err(ServiceError::conflict(
                "WorkUnit repository mode is fixed after its first Workspace or Execution",
            ));
        }
        let now = now_rfc3339();
        let next_version = expected_version + 1;
        let event = self.event(
            "work_unit.updated",
            "work_unit",
            id,
            &task,
            &actor,
            serde_json::json!({"task_id": task.id, "work_unit_id": id, "version": next_version}),
            &now,
            &source,
        );
        let write = WorkUnitRepo::update(
            &*self.db,
            UpdateWorkUnit {
                id: id.to_owned(),
                expected_version,
                title,
                scope,
                execution_instructions,
                parent_work_unit_id: None,
                requires_integration,
                updated_at: now,
            },
            event,
        )
        .await?;
        self.domain_events.publish_committed(&write.event);
        Ok(write.record)
    }

    pub async fn allocate(
        &self,
        source: CollaborationActorSource,
        id: &str,
        expected_version: i64,
        role: String,
        assigned_actor: Option<ActorRef>,
    ) -> Result<WorkUnit> {
        let (task, actor) = self.authorize_work_unit(&source, id).await?;
        if let Some(assigned_actor) = assigned_actor.as_ref() {
            let api_actor = match assigned_actor {
                db::ActorRef::Human(id) => api_types::ActorRef::Human(id.clone()),
                db::ActorRef::Agent(id) => api_types::ActorRef::Agent(id.clone()),
            };
            if !crate::task_rework::reviewer_is_independent(&self.db, id, &api_actor).await? {
                return Err(invalid(
                    "independent review cannot use the Actor assigned to or contributing to the reviewed result",
                ));
            }
            if !range_review::range_allocation_is_independent(&self.db, id, assigned_actor).await? {
                return Err(invalid(
                    "independent range review cannot use a Human contributor of the range",
                ));
            }
            let dependent_reviewer: i64 = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM work_unit_review_subject s
                    JOIN work_unit review ON review.id = s.review_work_unit_id
                    WHERE s.reviewed_work_unit_id = ?
                      AND review.assigned_actor_kind = ?
                      AND review.assigned_actor_id = ?
                )",
            )
            .bind(id)
            .bind(assigned_actor.kind().to_string())
            .bind(assigned_actor.id())
            .fetch_one(self.db.pool())
            .await?;
            if dependent_reviewer != 0 && assigned_actor.kind() == db::ActorKind::Human {
                return Err(invalid(
                    "correction Actor cannot also be assigned as the dependent independent reviewer",
                ));
            }
        }
        let now = now_rfc3339();
        let event = self.event(
            "work_unit.allocation_changed", "work_unit", id, &task, &actor,
            serde_json::json!({"task_id": task.id, "work_unit_id": id, "version": expected_version + 1}), &now,
            &source,
        );
        let write = WorkUnitRepo::allocate(
            &*self.db,
            AllocateWorkUnit {
                id: id.to_owned(),
                expected_version,
                role,
                assigned_actor,
                updated_at: now,
            },
            event,
        )
        .await?;
        self.domain_events.publish_committed(&write.event);
        Ok(write.record)
    }

    pub async fn transition(
        &self,
        source: CollaborationActorSource,
        id: &str,
        expected_version: i64,
        status: WorkUnitStatus,
    ) -> Result<WorkUnit> {
        let (task, actor) = self.authorize_work_unit(&source, id).await?;
        self.transition_inner(
            id,
            expected_version,
            status,
            task,
            Some((source, actor)),
            None,
        )
        .await
    }

    /// Complete or cancel a WorkUnit from a deterministic system consumer.
    /// The caller must have already established exact Task and WorkUnit
    /// identity; this path records a `system` event and never invents a Human
    /// authority.
    pub(crate) async fn transition_system(
        &self,
        id: &str,
        expected_version: i64,
        status: WorkUnitStatus,
        coordination_authorization_version: Option<i64>,
    ) -> Result<WorkUnit> {
        let task_id = WorkUnitRepo::get_task_id(&*self.db, id)
            .await?
            .ok_or_else(|| not_found("work_unit", id))?;
        let task = TaskRepo::get_by_id(&*self.db, &task_id, false)
            .await?
            .ok_or_else(|| not_found("task", task_id))?;
        self.transition_inner(
            id,
            expected_version,
            status,
            task,
            None,
            coordination_authorization_version,
        )
        .await
    }

    async fn transition_inner(
        &self,
        id: &str,
        expected_version: i64,
        status: WorkUnitStatus,
        task: Task,
        authority: Option<(CollaborationActorSource, ActorRef)>,
        coordination_authorization_version: Option<i64>,
    ) -> Result<WorkUnit> {
        let unit = WorkUnitRepo::get_by_id(&*self.db, id)
            .await?
            .ok_or_else(|| not_found("work_unit", id))?;
        let active = WorkUnitRepo::list_active_execution_ids(&*self.db, id).await?;
        if !active.is_empty() {
            return Err(invalid(
                "WorkUnit with a running Execution cannot be completed or cancelled",
            ));
        }
        if status == WorkUnitStatus::Completed {
            if WorkUnitRepo::list_dependencies(&*self.db, id)
                .await?
                .iter()
                .any(|dependency| !dependency.satisfied)
            {
                return Err(invalid(
                    "WorkUnit cannot complete before its dependencies are satisfied",
                ));
            }
            if unit.requires_integration {
                let has_result: i64 = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM execution e
                        WHERE e.work_unit_id = ? AND e.task_id = ?
                          AND e.work_unit_version = ?
                          AND e.status = 'completed'
                          AND (
                              EXISTS (
                                  SELECT 1 FROM execution_repository_result result
                                  WHERE result.execution_id = e.id
                                    AND result.task_id = e.task_id
                                    AND result.after_sha IS NOT NULL
                              )
                              OR (
                                  e.workspace_id IS NOT NULL AND e.after_sha IS NOT NULL
                                  AND EXISTS (
                                      SELECT 1 FROM workspace_scope scope
                                      WHERE scope.workspace_id = e.workspace_id
                                        AND scope.task_id = e.task_id
                                        AND scope.scope_kind = 'work_unit'
                                        AND scope.work_unit_id = e.work_unit_id
                                  )
                              )
                          )
                    )",
                )
                .bind(id)
                .bind(&task.id)
                .bind(unit.version)
                .fetch_one(self.db.pool())
                .await?;
                if has_result == 0 {
                    return Err(invalid(
                        "Repository WorkUnit requires a completed repository result SHA",
                    ));
                }
            }
        }
        let has_dependent_reviews: i64 = if status == WorkUnitStatus::Completed {
            sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM work_unit_review_subject
                    WHERE task_id = ? AND reviewed_work_unit_id = ?
                )",
            )
            .bind(&task.id)
            .bind(id)
            .fetch_one(self.db.pool())
            .await?
        } else {
            0
        };
        let reviewed_result = if has_dependent_reviews != 0 {
            if unit.version != expected_version {
                return Err(db::DbError::VersionConflict.into());
            }
            let execution = crate::task_rework::latest_completed_work_unit_execution(
                &self.db,
                &task.id,
                id,
                unit.version,
            )
            .await?
            .ok_or_else(|| {
                invalid("reviewed WorkUnit requires an exact completed Execution result")
            })?;
            let result_artifact: Option<(String, Option<String>)> = sqlx::query_as(
                "SELECT p.artifact_id, a.digest FROM artifact_execution_producer p
                 JOIN artifact a ON a.id = p.artifact_id AND a.task_id = p.task_id
                 WHERE p.execution_id = ? AND p.task_id = ?
                 ORDER BY CASE WHEN a.kind = 'review_report' THEN 0 WHEN a.kind = 'summary' THEN 1 ELSE 2 END,
                          p.artifact_id LIMIT 1",
            )
            .bind(&execution.id)
            .bind(&task.id)
            .fetch_optional(self.db.pool())
            .await?;
            let artifact_inputs = sqlx::query(
                "SELECT artifact_id, artifact_digest, producer_execution_id
                 FROM work_unit_artifact_input
                 WHERE work_unit_id = ? AND task_id = ? ORDER BY artifact_id",
            )
            .bind(id)
            .bind(&task.id)
            .fetch_all(self.db.pool())
            .await?
            .into_iter()
            .map(|row| {
                Ok(serde_json::json!({
                    "artifact_id": row.try_get::<String, _>("artifact_id")?,
                    "digest": row.try_get::<String, _>("artifact_digest")?,
                    "producer_execution_id": row.try_get::<String, _>("producer_execution_id")?,
                }))
            })
            .collect::<std::result::Result<Vec<_>, sqlx::Error>>()?;
            if !artifact_inputs.is_empty() && result_artifact.is_none() {
                return Err(invalid(
                    "a package WorkUnit with pinned Artifact inputs must produce a selected delivery Artifact before review",
                ));
            }
            let (result_workspace_id, workspace_snapshot_digest) = if let Some(workspace_id) =
                execution.workspace_id.as_deref()
            {
                let workspace = WorkspaceRepo::get_by_id(&*self.db, workspace_id)
                    .await?
                    .ok_or_else(|| not_found("workspace", workspace_id))?;
                let scope = WorkUnitWorkspaceRepo::get_scope_by_id(&*self.db, workspace_id)
                    .await?
                    .ok_or_else(|| not_found("workspace", workspace_id))?;
                if workspace.task_id != task.id
                    || workspace.status != WorkspaceStatus::Ready
                    || scope.task_id != task.id
                    || scope.kind != WorkspaceScopeKind::WorkUnit
                    || scope.work_unit_id.as_deref() != Some(id)
                {
                    return Err(invalid(
                        "reviewed result Workspace is not the exact ready WorkUnit Workspace",
                    ));
                }
                let live_head = git::get_current_sha(Path::new(&workspace.worktree_path)).await?;
                if execution.after_sha.as_deref() != Some(live_head.as_str()) {
                    return Err(invalid(
                        "reviewed result Workspace no longer matches its exact Execution commit",
                    ));
                }
                let digest =
                    crate::ValidationService::snapshot_digest(&workspace.worktree_path).await?;
                (Some(workspace_id.to_owned()), Some(digest))
            } else {
                (None, None)
            };
            let (result_artifact_id, result_artifact_digest) =
                if let Some((artifact_id, digest)) = result_artifact {
                    let digest = digest
                        .filter(|digest| !digest.trim().is_empty())
                        .ok_or_else(|| {
                            invalid("reviewed delivery Artifact requires an exact digest")
                        })?;
                    (Some(artifact_id), Some(digest))
                } else {
                    (None, None)
                };
            let (manifest_id, manifest_json, manifest_digest) =
                if let (Some(artifact_id), Some(artifact_digest)) = (
                    result_artifact_id.as_deref(),
                    result_artifact_digest.as_deref(),
                ) {
                    let manifest = serde_json::json!({
                        "schema_version": 1,
                        "task_id": task.id,
                        "work_unit_id": id,
                        "work_unit_version": unit.version,
                        "result_execution_id": execution.id,
                        "source_artifacts": artifact_inputs,
                        "delivery_artifact": {
                            "artifact_id": artifact_id,
                            "digest": artifact_digest,
                            "producer_execution_id": execution.id,
                        },
                    });
                    let manifest_json = manifest.to_string();
                    let manifest_digest = hex::encode(Sha256::digest(manifest_json.as_bytes()));
                    (
                        Some(Uuid::new_v4().to_string()),
                        Some(manifest_json),
                        Some(manifest_digest),
                    )
                } else {
                    (None, None, None)
                };
            Some(db::CompleteReviewedWorkUnitResult {
                execution_id: execution.id,
                result_artifact_id,
                result_artifact_digest,
                result_commit_sha: execution.after_sha,
                result_workspace_id,
                workspace_snapshot_digest,
                manifest_id,
                manifest_json,
                manifest_digest,
            })
        } else {
            None
        };
        let now = now_rfc3339();
        let event_name = match status {
            WorkUnitStatus::Completed => "work_unit.completed",
            WorkUnitStatus::Cancelled => "work_unit.cancelled",
            WorkUnitStatus::Open => return Err(invalid("WorkUnit cannot transition back to open")),
        };
        let mut event_payload = serde_json::json!({"task_id": task.id, "work_unit_id": id, "version": expected_version + 1, "status": status.to_string()});
        if let Some(reviewed_result) = reviewed_result.as_ref() {
            event_payload["reviewed_result"] = serde_json::json!({
                "work_unit_version": unit.version,
                "execution_id": reviewed_result.execution_id,
                "artifact_id": reviewed_result.result_artifact_id,
                "commit_sha": reviewed_result.result_commit_sha,
                "workspace_id": reviewed_result.result_workspace_id,
                "workspace_snapshot_digest": reviewed_result.workspace_snapshot_digest,
            });
        }
        let event = if let Some((source, actor)) = authority.as_ref() {
            self.event(
                event_name,
                "work_unit",
                id,
                &task,
                actor,
                event_payload,
                &now,
                source,
            )
        } else {
            CreateDomainEvent {
                id: new_uuid_v4(),
                event_type: event_name.to_owned(),
                entity_type: "work_unit".to_owned(),
                entity_id: id.to_owned(),
                actor_type: "system".to_owned(),
                actor_id: None,
                scope_type: "task".to_owned(),
                scope_id: task.id.clone(),
                correlation_id: new_uuid_v4(),
                causation_id: None,
                causation_depth: 0,
                dedupe_key: Some(format!("{event_name}:{id}")),
                payload_json: event_payload.to_string(),
                created_at: now.clone(),
            }
        };
        let write = if let Some(expected_authorization_version) = coordination_authorization_version
        {
            WorkUnitRepo::transition_with_coordination_fence(
                &*self.db,
                TransitionWorkUnit {
                    id: id.to_owned(),
                    expected_version,
                    status,
                    updated_at: now,
                    reviewed_result,
                },
                expected_authorization_version,
                event,
            )
            .await?
        } else {
            WorkUnitRepo::transition(
                &*self.db,
                TransitionWorkUnit {
                    id: id.to_owned(),
                    expected_version,
                    status,
                    updated_at: now,
                    reviewed_result,
                },
                event,
            )
            .await?
        };
        self.domain_events.publish_committed(&write.event);
        Ok(write.record)
    }

    pub async fn add_dependency(
        &self,
        source: CollaborationActorSource,
        id: &str,
        depends_on_id: &str,
        expected_version: i64,
    ) -> Result<WorkUnitDependency> {
        let (task, actor) = self.authorize_work_unit(&source, id).await?;
        self.ensure_dependencies_not_pinned(id).await?;
        self.ensure_work_unit_in_task(&task, depends_on_id).await?;
        let now = now_rfc3339();
        let event = self.event(
            "work_unit.dependency_added", "work_unit", id, &task, &actor,
            serde_json::json!({"task_id": task.id, "work_unit_id": id, "depends_on_work_unit_id": depends_on_id, "version": expected_version + 1}), &now,
            &source,
        );
        let write = WorkUnitRepo::add_dependency(
            &*self.db,
            AddWorkUnitDependency {
                work_unit_id: id.to_owned(),
                depends_on_work_unit_id: depends_on_id.to_owned(),
                expected_version,
                created_by: actor,
                created_at: now,
            },
            event,
        )
        .await?;
        self.domain_events.publish_committed(&write.event);
        Ok(write.record)
    }

    pub async fn remove_dependency(
        &self,
        source: CollaborationActorSource,
        id: &str,
        depends_on_id: &str,
        expected_version: i64,
    ) -> Result<WorkUnit> {
        let (task, actor) = self.authorize_work_unit(&source, id).await?;
        self.ensure_dependencies_not_pinned(id).await?;
        self.ensure_work_unit_in_task(&task, depends_on_id).await?;
        let now = now_rfc3339();
        let event = self.event(
            "work_unit.dependency_removed", "work_unit", id, &task, &actor,
            serde_json::json!({"task_id": task.id, "work_unit_id": id, "depends_on_work_unit_id": depends_on_id, "version": expected_version + 1}), &now,
            &source,
        );
        let write = WorkUnitRepo::remove_dependency(
            &*self.db,
            db::RemoveWorkUnitDependency {
                work_unit_id: id.to_owned(),
                depends_on_work_unit_id: depends_on_id.to_owned(),
                expected_version,
                updated_at: now,
            },
            event,
        )
        .await?;
        self.domain_events.publish_committed(&write.event);
        Ok(write.record)
    }

    pub async fn dependencies(
        &self,
        source: CollaborationActorSource,
        id: &str,
    ) -> Result<Vec<WorkUnitDependency>> {
        self.authorize_work_unit(&source, id).await?;
        Ok(WorkUnitRepo::list_dependencies(&*self.db, id).await?)
    }

    pub async fn readiness(
        &self,
        source: CollaborationActorSource,
        id: &str,
    ) -> Result<WorkUnitReadiness> {
        let unit = self.get(source, id).await?;
        self.readiness_for_unit(&unit, None, None).await
    }

    /// The dependency barrier expands the whole Task graph. Read it once per
    /// authorized list, never across requests or as authority for dispatch.
    pub async fn list_with_readiness(
        &self,
        source: CollaborationActorSource,
        task_id: &str,
    ) -> Result<Vec<(WorkUnit, WorkUnitReadiness)>> {
        let units = self.list(source, task_id).await?;
        let blocked = sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT work_unit_id FROM review_plan_checkpoint_candidate_barrier
             WHERE task_id = ? AND reviewed_pass = 0",
        )
        .bind(task_id)
        .fetch_all(self.db.pool())
        .await?
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
        let mut facts = self.db.task_work_unit_facts(task_id).await?;
        let mut result = Vec::with_capacity(units.len());
        for unit in units {
            let waiting = blocked.contains(&unit.id);
            let readiness = self
                .readiness_for_unit(
                    &unit,
                    Some(waiting),
                    Some(facts.remove(&unit.id).unwrap_or_default()),
                )
                .await?;
            result.push((unit, readiness));
        }
        Ok(result)
    }

    async fn readiness_for_unit(
        &self,
        unit: &WorkUnit,
        checkpoint_wait: Option<bool>,
        facts: Option<db::WorkUnitFacts>,
    ) -> Result<WorkUnitReadiness> {
        let id = unit.id.as_str();
        let (dependencies, active_execution_ids, integrated) = match facts {
            Some(facts) => (
                facts.dependencies,
                facts.running_ids,
                Some(facts.integrated),
            ),
            None => (
                WorkUnitRepo::list_dependencies(&*self.db, id).await?,
                WorkUnitRepo::list_active_execution_ids(&*self.db, id).await?,
                None,
            ),
        };
        let unsatisfied_dependency_ids = dependencies
            .iter()
            .filter(|dependency| !dependency.satisfied)
            .map(|dependency| dependency.depends_on_work_unit_id.clone())
            .collect::<Vec<_>>();
        let awaiting_review_approval = if let (Some(gate_id), Some(line_id)) = (
            unit.review_approval_gate_id.as_deref(),
            unit.review_approval_line_id.as_deref(),
        ) {
            let current_approval: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                    SELECT 1 FROM work_unit_review_line line
                    JOIN gate gate ON gate.id = ? AND gate.task_id = line.task_id
                    JOIN gate_evaluation evaluation
                      ON evaluation.gate_id = gate.id AND evaluation.task_id = gate.task_id
                     AND evaluation.outcome = 'satisfied'
                     AND evaluation.policy_revision = gate.active_policy_revision
                    JOIN gate_evaluation_input input
                      ON input.evaluation_id = evaluation.id AND input.task_id = evaluation.task_id
                     AND input.input_kind = 'review_line' AND input.input_id = line.id
                     AND input.input_version = line.revision AND input.status = 'pass'
                    WHERE line.id = ? AND line.latest_verdict = 'pass'
                      AND line.current_result_execution_id IS NOT NULL
                      AND evaluation.id = (
                          SELECT latest.id FROM gate_evaluation latest
                          WHERE latest.gate_id = gate.id
                              ORDER BY latest.evaluated_at DESC, latest.id DESC LIMIT 1
                      )
                )",
            )
            .bind(gate_id)
            .bind(line_id)
            .fetch_one(self.db.pool())
            .await?;
            !current_approval
        } else {
            false
        };
        let awaiting_integration = unit.status == WorkUnitStatus::Completed
            && unit.requires_integration
            && !match integrated {
                Some(success) => success,
                None => WorkUnitRepo::list_integrations(&*self.db, id)
                    .await?
                    .iter()
                    .any(|integration| integration.outcome == WorkUnitIntegrationOutcome::Success),
            };
        // A closed unit cannot launch. Keep its dependency, approval and
        // integration evidence, but skip all launch-only lookups.
        if unit.status != WorkUnitStatus::Open {
            return Ok(WorkUnitReadiness {
                dependencies,
                runnable: false,
                ready_for_allocation: false,
                active_execution_ids,
                unsatisfied_dependency_ids,
                awaiting_integration,
                awaiting_acceptance: false,
                awaiting_review_approval,
            });
        }
        let allocation_eligible = if let Some(assigned_actor) = unit.assigned_actor.as_ref() {
            let active_member = sqlx::query_scalar::<_, i64>(
                "SELECT EXISTS(
                    SELECT 1 FROM task_role tr
                    JOIN role_membership rm ON rm.task_role_id = tr.id
                    WHERE tr.task_id = ? AND tr.role = ?
                      AND rm.actor_kind = ? AND rm.actor_id = ? AND rm.status = 'active'
                )",
            )
            .bind(&unit.task_id)
            .bind(&unit.role)
            .bind(assigned_actor.kind().to_string())
            .bind(assigned_actor.id())
            .fetch_one(self.db.pool())
            .await?
                != 0;
            active_member
                && (!unit.requires_integration || matches!(assigned_actor, ActorRef::Agent(_)))
        } else {
            true
        };
        let last_status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM execution WHERE work_unit_id = ?
             ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(self.db.pool())
        .await?;
        let awaiting_acceptance =
            active_execution_ids.is_empty() && last_status.as_deref() == Some("completed");
        let has_review_subject: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM work_unit_review_subject WHERE review_work_unit_id = ?)",
        )
        .bind(id)
        .fetch_one(self.db.pool())
        .await?;
        let formal_review = crate::role_capabilities::task_role_name_has_capability(
            &self.db,
            &unit.task_id,
            &unit.role,
            api_types::TaskRoleCapability::FormalReview,
        )
        .await?;
        let frozen_range = range_review::frozen_range(&self.db, id).await?;
        let review_subject_ready = if let Some(frozen) = frozen_range.as_ref() {
            formal_review && range_review::range_review_ready(&self.db, frozen).await?
        } else if has_review_subject || formal_review {
            if !has_review_subject || !formal_review {
                false
            } else {
                crate::task_rework::review_subject_ready(&self.db, id).await?
            }
        } else {
            true
        };
        let awaiting_review_checkpoint = match checkpoint_wait {
            Some(waiting) => waiting,
            None => {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM review_plan_checkpoint_candidate_barrier
                     WHERE task_id = ? AND work_unit_id = ? AND reviewed_pass = 0)",
                )
                .bind(&unit.task_id)
                .bind(id)
                .fetch_one(self.db.pool())
                .await?
            }
        };
        let executor_available =
            !crate::executor_availability::work_unit_executor_availability(&self.db, unit)
                .await?
                .blocks_readiness();
        let report_repair_wait = formal_review
            && frozen_range.is_some()
            && crate::review_report_repair::blocks_dispatch(&self.db, id).await?;
        let scope_ready = !report_repair_wait
            && !awaiting_review_checkpoint
            && executor_available
            && active_execution_ids.is_empty()
            && unsatisfied_dependency_ids.is_empty()
            && !awaiting_acceptance
            && !awaiting_review_approval
            && review_subject_ready;
        let runnable = scope_ready && allocation_eligible;
        let ready_for_allocation =
            scope_ready && (unit.assigned_actor.is_none() || !allocation_eligible);
        Ok(WorkUnitReadiness {
            dependencies,
            runnable,
            ready_for_allocation,
            active_execution_ids,
            unsatisfied_dependency_ids,
            awaiting_integration,
            awaiting_acceptance,
            awaiting_review_approval,
        })
    }

    /// Bind an explicitly prepared Execution to this exact WorkUnit revision.
    /// SQLite rechecks Actor membership, assignment, dependencies, status,
    /// workspace scope, and same-WorkUnit concurrency in the admission trigger.
    pub async fn bind_execution(
        &self,
        source: CollaborationActorSource,
        id: &str,
        expected_version: i64,
        execution: CreateExecution,
    ) -> Result<Execution> {
        let (task, actor) = self.authorize_work_unit(&source, id).await?;
        if execution.task_id != task.id || execution.actor_ref.as_ref() != Some(&actor) {
            return Err(invalid(
                "WorkUnit Execution Task and Actor must match the authorized source",
            ));
        }
        if execution.actor_ref.is_none() {
            return Err(invalid("WorkUnit Execution requires an explicit ActorRef"));
        }
        if let ActorRef::Agent(agent_id) = &actor {
            let agent = AgentRepo::get_by_id(&*self.db, agent_id)
                .await?
                .ok_or_else(|| not_found("agent", agent_id))?;
            if !crate::agent_capacity::has_running_execution_capacity(&self.db, &agent).await? {
                return Err(db::DbError::AgentAtCapacity.into());
            }
        }
        if execution.status != ExecutionStatus::Running {
            return Err(invalid(
                "WorkUnit Execution must start in the running state",
            ));
        }
        let current = WorkUnitRepo::get_by_id(&*self.db, id)
            .await?
            .ok_or_else(|| not_found("work_unit", id))?;
        if current.version != expected_version || current.status != WorkUnitStatus::Open {
            return Err(db::DbError::VersionConflict.into());
        }
        if !crate::executor_availability::work_unit_executor_availability(&self.db, &current)
            .await?
            .fresh_admission_allowed()
        {
            return Err(invalid(
                "WorkUnit executor availability defers fresh admission until its exact retry deadline; use the idempotent same-Agent follow-up path",
            ));
        }
        let mut workspace_lock_keys = vec![format!("work-unit-workspace:{id}")];
        workspace_lock_keys.extend(
            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, id)
                .await?
                .into_iter()
                .map(|workspace| workspace.id),
        );
        workspace_lock_keys.sort();
        workspace_lock_keys.dedup();
        let mut _workspace_guards = Vec::with_capacity(workspace_lock_keys.len());
        for lock_key in workspace_lock_keys {
            _workspace_guards.push(self.integration_locks.acquire(&lock_key).await);
        }
        let current = WorkUnitRepo::get_by_id(&*self.db, id)
            .await?
            .ok_or_else(|| not_found("work_unit", id))?;
        if current.version != expected_version || current.status != WorkUnitStatus::Open {
            return Err(db::DbError::VersionConflict.into());
        }
        let workspace_leases = crate::task_service::TaskService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.event_bus),
        )
        .prepare_work_unit_workspace_leases(&task, &current, &execution, &actor)
        .await?;
        let now = execution.created_at.clone();
        let event = self.event(
            "execution.started", "execution", &execution.id, &task, &actor,
            serde_json::json!({"task_id": task.id, "work_unit_id": id, "execution_id": execution.id, "work_unit_version": expected_version}), &now,
            &source,
        );
        let write = WorkUnitExecutionRepo::create_for_work_unit(
            &*self.db,
            CreateWorkUnitExecution {
                execution,
                work_unit_id: id.to_owned(),
                work_unit_version: expected_version,
                workspace_leases,
            },
            event,
        )
        .await?;
        self.domain_events.publish_committed(&write.event);
        Ok(write.record)
    }

    /// Prepare only already allocated Agent scopes from an exact, currently
    /// authorized plan or its durable quality/rework circuit. This never creates or assigns WorkUnits.
    pub(crate) async fn prepare_coordination_workspaces(
        &self,
        task_id: &str,
        user_id: &str,
        authorization_version: i64,
    ) -> Result<Vec<String>> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT unit.id FROM work_unit unit
             JOIN task_coordination coordination ON coordination.task_id = unit.task_id
             WHERE unit.task_id = ? AND unit.status = 'open'
               AND unit.assigned_actor_kind = 'agent'
               AND coordination.mode != 'manual' AND coordination.revoked_at IS NULL
               AND coordination.team_stale = 0 AND coordination.authorization_version = ?
               AND (
                   EXISTS (SELECT 1 FROM task_coordination_materialization materialization
                           JOIN json_each(materialization.work_unit_ids_json) member ON member.value = unit.id
                           WHERE materialization.task_id = unit.task_id
                             AND materialization.authorization_version = coordination.authorization_version)
                   OR EXISTS (SELECT 1 FROM task_quality_request quality
                              WHERE quality.task_id = unit.task_id AND quality.work_unit_id = unit.id
                                AND quality.state IN ('work_created', 'running'))
                   OR EXISTS (SELECT 1 FROM task_rework_automation_intent rework
                              WHERE rework.task_id = unit.task_id AND rework.correction_work_unit_id = unit.id
                                AND rework.state = 'completed')
                   OR EXISTS (SELECT 1 FROM review_correction_link correction
                              WHERE correction.task_id = unit.task_id
                                AND correction.correction_work_unit_id = unit.id)
               )
               AND NOT EXISTS (SELECT 1 FROM task_dispatch WHERE task_id = unit.task_id AND state IN ('paused', 'cancelled'))
               AND NOT EXISTS (SELECT 1 FROM task_lifecycle WHERE task_id = unit.task_id AND state IN ('cancelled', 'done', 'merging'))
             ORDER BY unit.id",
        ).bind(task_id).bind(authorization_version).fetch_all(self.db.pool()).await?;
        let source = CollaborationActorSource::Human(user_id.to_owned());
        let mut blockers = Vec::new();
        for id in ids {
            let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, &id).await? else {
                continue;
            };
            let Some(role) = db::canonical_task_role_name(&unit.role) else {
                continue;
            };
            let Some(task_role) =
                db::TaskRoleRepo::get_by_task_and_role(&*self.db, task_id, &role).await?
            else {
                continue;
            };
            let formal_review = crate::role_capabilities::current_task_role_has_capability(
                &self.db,
                &task_role.id,
                api_types::TaskRoleCapability::FormalReview,
            )
            .await?;
            if !unit.requires_integration && !formal_review {
                continue;
            }
            let group = WorkspaceRepo::get_group_by_work_unit_id(&*self.db, &id).await?;
            if group.is_none()
                && !WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, &id)
                    .await?
                    .is_empty()
            {
                // A V181 single-Workspace WorkUnit is historical evidence. It
                // has no safe group root to infer, so leave it on its original
                // execution path.
                continue;
            }
            if formal_review
                && range_review::frozen_range(&self.db, &id).await?.is_none()
                && self
                    .freeze_review_subject_repositories(&id)
                    .await?
                    .is_empty()
            {
                // Artifact-only reviews keep the isolated context and
                // receive no implicit repository WorkspaceGroup.
                continue;
            }
            match self.readiness(source.clone(), &id).await {
                Ok(readiness) if readiness.runnable => {}
                Ok(_) => continue,
                Err(error) => {
                    blockers.push(format!("workspace_preparation_failed: {id}: {error}"));
                    continue;
                }
            }
            if let Err(error) = self.prepare_workspace_group(source.clone(), &id).await {
                blockers.push(format!("workspace_preparation_failed: {id}: {error}"));
            }
        }
        Ok(blockers)
    }

    async fn workspace_group_members(
        &self,
        task: &Task,
        work_unit: &db::WorkUnit,
        formal_review: bool,
    ) -> Result<Vec<WorkspaceGroupMember>> {
        let task_repositories = TaskRepo::list_repositories(&*self.db, &task.id).await?;
        let mut members = Vec::new();
        if formal_review {
            if let Some(frozen) = range_review::frozen_range(&self.db, &work_unit.id).await? {
                return self.range_review_group_members(task, &frozen).await;
            }
            let subject = self
                .freeze_review_subject_repositories(&work_unit.id)
                .await?;
            for row in subject {
                let base_sha = row.result_commit_sha.clone().ok_or_else(|| {
                    invalid("Review subject repository has no exact result commit")
                })?;
                if row.result_workspace_id.is_none()
                    || row.result_execution_id.is_none()
                    || row.reviewed_work_unit_version.is_none()
                {
                    return Err(invalid(
                        "Review subject repository is not frozen to an exact result Workspace",
                    ));
                }
                let repository = task_repositories
                    .iter()
                    .find(|repository| repository.repo_id == row.repo_id)
                    .filter(|repository| {
                        matches!(
                            repository.role,
                            db::TaskRepositoryRole::Primary | db::TaskRepositoryRole::Affected
                        )
                    })
                    .ok_or_else(|| {
                        invalid("Review subject repository is not writable in the Task scope")
                    })?;
                let repo = RepoRepo::get_by_id(&*self.db, &repository.repo_id)
                    .await?
                    .ok_or_else(|| not_found("repo", repository.repo_id.clone()))?;
                let repo_path = resolve_repo_source(&repo, &self.workspace_root).await?;
                git::commit_parents(Path::new(&repo_path), &base_sha)
                    .await
                    .map_err(|_| {
                        invalid("Review result commit is unavailable in its repository")
                    })?;
                members.push(WorkspaceGroupMember {
                    repo,
                    role: repository.role,
                    base_sha,
                    read_only: true,
                });
            }
            members.sort_by_key(|member| {
                task_repositories
                    .iter()
                    .find(|repository| repository.repo_id == member.repo.id)
                    .map(|repository| repository.position)
                    .unwrap_or(i64::MAX)
            });
            return Ok(members);
        }

        let selected = WorkUnitRepo::list_repository_ids(&*self.db, &work_unit.id).await?;
        let existing_workspaces =
            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, &work_unit.id).await?;
        let requirements =
            WorkUnitRepo::list_result_requirement_repositories(&*self.db, &work_unit.id).await?;
        for repository in &task_repositories {
            if !matches!(
                repository.role,
                db::TaskRepositoryRole::Primary | db::TaskRepositoryRole::Affected
            ) || (!selected.is_empty() && !selected.contains(&repository.repo_id))
            {
                continue;
            }
            let repo = RepoRepo::get_by_id(&*self.db, &repository.repo_id)
                .await?
                .ok_or_else(|| not_found("repo", repository.repo_id.clone()))?;
            let repo_path = resolve_repo_source(&repo, &self.workspace_root).await?;
            let required = requirements
                .iter()
                .find(|requirement| requirement.repo_id == repo.id);
            let previous_base = existing_workspaces
                .iter()
                .find(|workspace| workspace.repo_id == repo.id)
                .and_then(|workspace| workspace.before_sha.clone());
            let required_base = if let Some(requirement) = required {
                let base_sha = requirement.result_commit_sha.as_deref().ok_or_else(|| {
                    invalid("consumed repository result has no exact base commit")
                })?;
                git::commit_parents(Path::new(&repo_path), base_sha)
                    .await
                    .map_err(|_| {
                        invalid(
                            "consumed WorkUnit result commit is not available in the repository",
                        )
                    })?;
                Some(base_sha.to_owned())
            } else if previous_base.is_none() {
                let integration = prepare_integration_workspace_for_repository(
                    &self.db,
                    &self.workspace_root,
                    task,
                    &repo.id,
                    Some(Arc::clone(&self.repo_cache_locks)),
                )
                .await?;
                if integration.repo_id != repo.id {
                    return Err(invalid(
                        "Task integration Workspace does not match its WorkUnit repository",
                    ));
                }
                Some(git::get_current_sha(Path::new(&integration.worktree_path)).await?)
            } else {
                None
            };
            if required_base
                .as_deref()
                .zip(previous_base.as_deref())
                .is_some_and(|(required, previous)| required != previous)
            {
                return Err(invalid(
                    "existing WorkspaceGroup base differs from its pinned result requirement",
                ));
            }
            let base_sha = match (required_base, previous_base) {
                (Some(required), _) => required,
                (None, Some(previous)) => previous,
                (None, None) => git::get_current_sha(Path::new(&repo_path)).await?,
            };
            members.push(WorkspaceGroupMember {
                repo,
                role: repository.role,
                base_sha,
                read_only: false,
            });
        }
        if members.iter().all(|member| member.read_only) {
            return Err(invalid(
                "repository WorkUnit has no writable repository scope",
            ));
        }
        for repository in &task_repositories {
            if repository.role != db::TaskRepositoryRole::Context {
                continue;
            }
            let repo = RepoRepo::get_by_id(&*self.db, &repository.repo_id)
                .await?
                .ok_or_else(|| not_found("repo", repository.repo_id.clone()))?;
            let repo_path = resolve_repo_source(&repo, &self.workspace_root).await?;
            let observed_sha = git::get_current_sha(Path::new(&repo_path)).await?;
            let pin = TaskRepo::pin_context_repository_snapshot(
                &*self.db,
                db::CreateTaskRepositoryContextSnapshot {
                    task_id: task.id.clone(),
                    repo_id: repo.id.clone(),
                    commit_sha: observed_sha,
                    captured_at: now_rfc3339(),
                },
            )
            .await?;
            git::commit_parents(Path::new(&repo_path), &pin.commit_sha)
                .await
                .map_err(|_| invalid("pinned context repository commit is unavailable"))?;
            members.push(WorkspaceGroupMember {
                repo,
                role: repository.role,
                base_sha: pin.commit_sha,
                read_only: true,
            });
        }
        Ok(members)
    }

    async fn freeze_review_subject_repositories(
        &self,
        review_work_unit_id: &str,
    ) -> Result<Vec<db::WorkUnitReviewSubjectRepository>> {
        let subject = crate::task_rework::get_review_subject(&self.db, review_work_unit_id)
            .await?
            .ok_or_else(|| {
                invalid("Formal WorkUnit review requires its exact persisted subject")
            })?;
        let mut repositories =
            WorkUnitRepo::list_review_subject_repositories(&*self.db, review_work_unit_id).await?;
        if repositories.is_empty() {
            let reviewed = WorkUnitRepo::get_by_id(&*self.db, &subject.reviewed_work_unit_id)
                .await?
                .filter(|reviewed| reviewed.task_id == subject.task_id)
                .ok_or_else(|| not_found("work_unit", subject.reviewed_work_unit_id.clone()))?;
            if subject.result_workspace_id.is_none() && !reviewed.requires_integration {
                return Ok(repositories);
            }
            return Err(invalid("Review subject has no repository result rows"));
        }
        if repositories.iter().any(|repository| {
            repository.result_execution_id.is_none()
                || repository.reviewed_work_unit_version.is_none()
        }) {
            let result_execution_id = subject
                .result_execution_id
                .as_deref()
                .ok_or_else(|| invalid("Review subject has no completed result Execution"))?;
            let execution = ExecutionRepo::get_by_id(&*self.db, result_execution_id)
                .await?
                .filter(|execution| {
                    execution.task_id == subject.task_id
                        && execution.work_unit_id.as_deref()
                            == Some(subject.reviewed_work_unit_id.as_str())
                        && execution.status == ExecutionStatus::Completed
                })
                .ok_or_else(|| {
                    invalid("Review subject result Execution is not exact and complete")
                })?;
            let version = subject
                .reviewed_work_unit_version
                .ok_or_else(|| invalid("Review subject has no exact WorkUnit version"))?;
            if execution.work_unit_version != Some(version) {
                return Err(invalid("Review subject result Execution version differs"));
            }
            let results =
                ExecutionRepo::list_repository_results(&*self.db, result_execution_id).await?;
            let mut frozen = Vec::with_capacity(repositories.len());
            for repository in &repositories {
                let result = results
                    .iter()
                    .find(|result| result.repo_id == repository.repo_id)
                    .ok_or_else(|| invalid("Review subject repository result is missing"))?;
                frozen.push(db::WorkUnitReviewSubjectRepository {
                    reviewed_work_unit_version: Some(version),
                    result_execution_id: Some(result_execution_id.to_owned()),
                    result_artifact_id: repository
                        .result_artifact_id
                        .clone()
                        .or_else(|| subject.result_artifact_id.clone()),
                    result_commit_sha: result.after_sha.clone(),
                    result_workspace_id: Some(result.workspace_id.clone()),
                    workspace_snapshot_digest: result.snapshot_digest.clone(),
                    ..repository.clone()
                });
            }
            WorkUnitRepo::freeze_review_subject_repositories(
                &*self.db,
                review_work_unit_id,
                &frozen,
            )
            .await?;
            repositories =
                WorkUnitRepo::list_review_subject_repositories(&*self.db, review_work_unit_id)
                    .await?;
        }
        if !crate::task_rework::review_subject_ready(&self.db, review_work_unit_id).await? {
            return Err(invalid("Review subject repository results are not ready"));
        }
        Ok(repositories)
    }

    async fn prepare_group_member(
        &self,
        manager: &WorkspaceManager,
        task: &Task,
        work_unit: &db::WorkUnit,
        group: &WorkspaceGroup,
        member: &WorkspaceGroupMember,
    ) -> Result<Workspace> {
        let expected_path = manager
            .work_unit_group_worktree_path(&task.id, &work_unit.id, &group.id, &member.repo.id)
            .map_err(|error| invalid(error.to_string()))?;
        let mut existing = WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, &work_unit.id)
            .await?
            .into_iter()
            .find(|workspace| workspace.repo_id == member.repo.id);
        if let Some(workspace) = existing.as_ref() {
            let scope = WorkUnitWorkspaceRepo::get_scope_by_id(&*self.db, &workspace.id)
                .await?
                .ok_or_else(|| not_found("workspace scope", workspace.id.clone()))?;
            let expected_branch = if member.read_only {
                format!("detached:{}", member.base_sha)
            } else {
                workspace::work_unit_branch_name(&task.id, &work_unit.id, &workspace.id)
                    .map_err(|error| invalid(error.to_string()))?
            };
            if workspace.task_id != task.id
                || workspace.repo_id != member.repo.id
                || workspace.before_sha.as_deref() != Some(member.base_sha.as_str())
                || workspace.branch != expected_branch
                || scope.kind != WorkspaceScopeKind::WorkUnit
                || scope.task_id != task.id
                || scope.work_unit_id.as_deref() != Some(work_unit.id.as_str())
                || scope.workspace_group_id.as_deref() != Some(group.id.as_str())
                || Path::new(&workspace.worktree_path) != expected_path.as_path()
            {
                return Err(invalid(
                    "WorkspaceGroup member identity differs from its exact scope",
                ));
            }
            if workspace.status == WorkspaceStatus::Cleaning {
                return Err(invalid("WorkspaceGroup member cleanup is in progress"));
            }
            let repo_path = resolve_repo_source(&member.repo, &self.workspace_root).await?;
            if !expected_path.exists() {
                let branch_exists = if member.read_only {
                    git::commit_parents(Path::new(&repo_path), &member.base_sha)
                        .await
                        .is_ok()
                } else {
                    git::branch_exists(Path::new(&repo_path), &workspace.branch).await?
                };
                if branch_exists {
                    manager
                        .recover_group_worktree(
                            &repo_path,
                            workspace::GroupWorktreeIdentity {
                                task_id: &task.id,
                                work_unit_id: &work_unit.id,
                                group_id: &group.id,
                                workspace_id: &workspace.id,
                                repo_id: &member.repo.id,
                            },
                            &workspace.branch,
                        )
                        .await
                        .map_err(|error| invalid(error.to_string()))?;
                } else {
                    manager
                        .create_group_worktree(
                            &repo_path,
                            workspace::GroupWorktreeIdentity {
                                task_id: &task.id,
                                work_unit_id: &work_unit.id,
                                group_id: &group.id,
                                workspace_id: &workspace.id,
                                repo_id: &member.repo.id,
                            },
                            &member.base_sha,
                            member.read_only,
                        )
                        .await
                        .map_err(|error| invalid(error.to_string()))?;
                }
            }
            if member.read_only {
                manager
                    .set_group_worktree_read_only(
                        &task.id,
                        &work_unit.id,
                        &group.id,
                        &member.repo.id,
                    )
                    .await
                    .map_err(|error| invalid(error.to_string()))?;
                if git::get_current_sha(&expected_path).await? != member.base_sha
                    || !git::is_worktree_clean(&expected_path).await?
                {
                    return Err(invalid(format!(
                        "read-only repository {} changed from its pinned result",
                        member.repo.id
                    )));
                }
            } else if git::get_current_branch(&expected_path).await? != workspace.branch {
                return Err(invalid(
                    "WorkspaceGroup writable member is on another branch",
                ));
            }
            WorkspaceRepo::update_status(
                &*self.db,
                &workspace.id,
                WorkspaceStatus::Ready,
                None,
                &now_rfc3339(),
            )
            .await?;
            existing = WorkspaceRepo::get_by_id(&*self.db, &workspace.id).await?;
        } else {
            let workspace_id = new_uuid_v4();
            let branch = if member.read_only {
                format!("detached:{}", member.base_sha)
            } else {
                workspace::work_unit_branch_name(&task.id, &work_unit.id, &workspace_id)
                    .map_err(|error| invalid(error.to_string()))?
            };
            let created_at = now_rfc3339();
            let workspace = WorkUnitWorkspaceRepo::create_for_work_unit(
                &*self.db,
                db::CreateWorkUnitWorkspace {
                    workspace: db::CreateWorkspace {
                        id: workspace_id.clone(),
                        task_id: task.id.clone(),
                        repo_id: member.repo.id.clone(),
                        worktree_path: expected_path.to_string_lossy().into_owned(),
                        branch: branch.clone(),
                        status: WorkspaceStatus::Creating,
                        before_sha: Some(member.base_sha.clone()),
                        created_at: created_at.clone(),
                        updated_at: created_at,
                    },
                    work_unit_id: work_unit.id.clone(),
                    workspace_group_id: group.id.clone(),
                },
            )
            .await?;
            let repo_path = resolve_repo_source(&member.repo, &self.workspace_root).await?;
            if let Err(error) = manager
                .create_group_worktree(
                    &repo_path,
                    workspace::GroupWorktreeIdentity {
                        task_id: &task.id,
                        work_unit_id: &work_unit.id,
                        group_id: &group.id,
                        workspace_id: &workspace.id,
                        repo_id: &member.repo.id,
                    },
                    &member.base_sha,
                    member.read_only,
                )
                .await
            {
                let _ = WorkspaceRepo::update_status(
                    &*self.db,
                    &workspace.id,
                    WorkspaceStatus::Error,
                    Some(error.to_string()),
                    &now_rfc3339(),
                )
                .await;
                return Err(invalid(error.to_string()));
            }
            WorkspaceRepo::update_status(
                &*self.db,
                &workspace.id,
                WorkspaceStatus::Ready,
                None,
                &now_rfc3339(),
            )
            .await?;
            existing = WorkspaceRepo::get_by_id(&*self.db, &workspace.id).await?;
        }
        existing.ok_or_else(|| not_found("workspace", member.repo.id.clone()))
    }

    pub async fn prepare_workspace_group(
        &self,
        source: CollaborationActorSource,
        work_unit_id: &str,
    ) -> Result<WorkspaceGroup> {
        let (task, _) = self.authorize_work_unit(&source, work_unit_id).await?;
        let awaiting_checkpoint: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM review_plan_checkpoint_candidate_barrier
             WHERE task_id = ? AND work_unit_id = ? AND reviewed_pass = 0)",
        )
        .bind(&task.id)
        .bind(work_unit_id)
        .fetch_one(self.db.pool())
        .await?;
        if awaiting_checkpoint {
            return Err(ServiceError::Coordination {
                code: "review.checkpoint.pending",
                message: "the integrated prerequisite must pass its exact checkpoint review before preparing the consumer Workspace".to_owned(),
            });
        }
        let _preparation_guard = self
            .integration_locks
            .acquire(&format!("work-unit-workspace:{work_unit_id}"))
            .await;
        let _integration_guard = self
            .integration_locks
            .acquire(&format!("task-integration:{}", task.id))
            .await;
        // A normal prerequisite wait must not create a failed durable
        // preparation operation on every dispatcher tick. The Task integration
        // mutex is already held, and admission/Start repeat the SQL fence.
        if let Some(barrier) =
            crate::review_range::correction_barrier::pending(&self.db, &task.id, work_unit_id)
                .await?
        {
            return Err(crate::review_range::correction_barrier::error(&barrier));
        }
        let operation = self
            .integration_operations
            .acquire(
                &task.id,
                db::TaskIntegrationOperationKind::WorkUnitWorkspacePrepare,
                work_unit_id,
            )
            .await?;
        let result = async {
            let unit = WorkUnitRepo::get_by_id(&*self.db, work_unit_id)
                .await?
                .ok_or_else(|| not_found("work_unit", work_unit_id))?;
            let role = db::canonical_task_role_name(&unit.role)
                .ok_or_else(|| invalid("WorkUnit role is not a TaskRole"))?;
            let task_role = db::TaskRoleRepo::get_by_task_and_role(&*self.db, &task.id, &role)
                .await?
                .ok_or_else(|| invalid("WorkUnit requires an existing TaskRole"))?;
            let formal_review = crate::role_capabilities::current_task_role_has_capability(
                &self.db,
                &task_role.id,
                api_types::TaskRoleCapability::FormalReview,
            )
            .await?;
            if formal_review
                && range_review::frozen_range(&self.db, work_unit_id)
                    .await?
                    .is_none()
            {
                self.freeze_review_subject_repositories(work_unit_id).await?;
            }
            if unit.status != WorkUnitStatus::Open
                || !self.readiness(source, work_unit_id).await?.runnable
            {
                return Err(invalid("WorkUnit is not runnable"));
            }
            if !unit.requires_integration && !formal_review {
                return Err(invalid(
                    "WorkUnit does not require a repository WorkspaceGroup",
                ));
            }
            let members = self
                .workspace_group_members(&task, &unit, formal_review)
                .await?;
            if members.is_empty() {
                return Err(invalid(
                    "repository WorkUnit has no exact repository WorkspaceGroup members",
                ));
            }
            let manager = WorkspaceManager::new(self.workspace_root.clone())
                .with_repo_cache_locks(Arc::clone(&self.repo_cache_locks));
            let existing_workspaces = WorkUnitWorkspaceRepo::list_by_work_unit_id(
                &*self.db,
                work_unit_id,
            )
            .await?;
            let existing_group =
                WorkspaceRepo::get_group_by_work_unit_id(&*self.db, work_unit_id).await?;
            let group = if let Some(group) = existing_group {
                if group.task_id != task.id || group.work_unit_id != unit.id {
                    return Err(invalid("WorkspaceGroup identity does not match WorkUnit"));
                }
                let expected_root = manager
                    .work_unit_group_path(&task.id, &unit.id, &group.id)
                    .map_err(|error| invalid(error.to_string()))?;
                if Path::new(&group.root_path) != expected_root.as_path() {
                    return Err(invalid("WorkspaceGroup root differs from its exact identity"));
                }
                group
            } else {
                if !existing_workspaces.is_empty() {
                    return Err(invalid(
                        "historical WorkUnit workspaces remain group-less and cannot be rewritten",
                    ));
                }
                let id = new_uuid_v4();
                let root = manager
                    .work_unit_group_path(&task.id, &unit.id, &id)
                    .map_err(|error| invalid(error.to_string()))?;
                if tokio::fs::try_exists(&root).await.map_err(|error| {
                    invalid(format!("failed to inspect WorkspaceGroup root: {error}"))
                })? {
                    return Err(invalid(
                        "WorkspaceGroup root already exists without its durable group record",
                    ));
                }
                tokio::fs::create_dir_all(&root).await.map_err(|error| {
                    invalid(format!("failed to create WorkspaceGroup root: {error}"))
                })?;
                WorkspaceRepo::create_group_for_work_unit(
                    &*self.db,
                    db::CreateWorkspaceGroup {
                        id,
                        task_id: task.id.clone(),
                        work_unit_id: unit.id.clone(),
                        root_path: root.to_string_lossy().into_owned(),
                        created_at: now_rfc3339(),
                    },
                )
                .await?
            };
            let expected_repo_ids = members
                .iter()
                .map(|member| member.repo.id.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if existing_workspaces
                .iter()
                .any(|workspace| !expected_repo_ids.contains(workspace.repo_id.as_str()))
            {
                return Err(invalid(
                    "WorkspaceGroup contains a repository outside the exact WorkUnit scope",
                ));
            }
            write_workspace_group_instructions(&group, &members).await?;
            for member in &members {
                self.prepare_group_member(&manager, &task, &unit, &group, member)
                    .await?;
            }
            let prepared = WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, work_unit_id)
                .await?;
            if prepared.len() != members.len()
                || prepared
                    .iter()
                    .any(|workspace| !expected_repo_ids.contains(workspace.repo_id.as_str()))
            {
                return Err(invalid(
                    "WorkspaceGroup repository members do not match the exact Task and WorkUnit scope",
                ));
            }
            Ok::<_, ServiceError>(group)
        }
        .await;
        let finish_result = operation
            .finish(if result.is_ok() {
                db::TaskIntegrationOperationStatus::Succeeded
            } else {
                db::TaskIntegrationOperationStatus::Failed
            })
            .await;
        match (result, finish_result) {
            (Ok(group), Ok(_)) => Ok(group),
            (Ok(_), Err(error)) => Err(error),
            (Err(error), _) => Err(error),
        }
    }

    /// Integrate each selected writable repository from the WorkUnit's pinned
    /// repository-set revision under one durable Task operation claim.
    pub async fn integrate(
        &self,
        source: CollaborationActorSource,
        work_unit_id: &str,
        execution_id: &str,
        idempotency_key: &str,
    ) -> Result<WorkUnitIntegrationBatch> {
        self.integrate_inner(
            source,
            work_unit_id,
            execution_id,
            idempotency_key,
            None,
            None,
        )
        .await
    }

    /// Deterministic local continuation for one exact authorized completed
    /// plan/quality/rework result. The caller is the Human who owns the running
    /// Task dispatch request; every authority and source fence is revalidated
    /// again in the repository's `BEGIN IMMEDIATE` admission transaction.
    pub(crate) async fn continue_automatic_integration(&self, work_unit_id: &str) -> Result<bool> {
        let Some(task_id) = WorkUnitRepo::get_task_id(&*self.db, work_unit_id).await? else {
            return Ok(false);
        };
        // Recovery and durable reconciliation come before fresh-source
        // selection. A previously admitted parent must never remain running
        // merely because a later authorization/source no longer satisfies the
        // new-admission preflight.
        if let Some(receipt) = WorkUnitRepo::get_running_auto_integration_receipt_for_work_unit(
            &*self.db,
            &task_id,
            work_unit_id,
        )
        .await?
        {
            return self.recover_running_automatic_integration(&receipt).await;
        }
        let Some(mut admission) = self.auto_integration_admission(work_unit_id).await? else {
            return Ok(false);
        };
        let mut key = admission.idempotency_key.clone();
        if let Some(receipt) =
            WorkUnitRepo::get_auto_integration_receipt_by_key(&*self.db, &admission.task_id, &key)
                .await?
        {
            if receipt.state.is_terminal() {
                return Ok(false);
            }
        } else if let Some(receipt) = WorkUnitRepo::get_auto_integration_receipt_for_result(
            &*self.db,
            &admission.task_id,
            &admission.work_unit_id,
            &admission.execution_id,
        )
        .await?
        {
            // The exact result can have only one automatic continuation. A
            // later source row for the same result cannot mint a second key;
            // a running receipt is recovered under its original key.
            if receipt.state.is_terminal() {
                return Ok(false);
            }
            key = receipt.idempotency_key;
            admission.idempotency_key = key.clone();
        }
        let source = CollaborationActorSource::Human(admission.caller_user_id.clone());
        let result = self
            .integrate_inner(
                source,
                work_unit_id,
                &admission.execution_id,
                &key,
                Some(admission.clone()),
                None,
            )
            .await;
        match result {
            Ok(_) => {
                self.finish_automatic_integration_from_parent(&admission.task_id, &key)
                    .await
            }
            Err(ServiceError::Db(db::DbError::WorkUnitIntegrationAlreadySucceeded)) => {
                // The admission transaction found and reused the exact existing
                // success and already terminalized this receipt. No second Git
                // effect, parent row, or success event was created.
                Ok(true)
            }
            Err(error) if automatic_integration_admission_race(&error) => {
                tracing::debug!(
                    work_unit_id = %work_unit_id,
                    %error,
                    "automatic WorkUnit integration lost its admission race"
                );
                Ok(false)
            }
            Err(error) => {
                if let Some(record) = WorkUnitRepo::get_integration_by_idempotency(
                    &*self.db,
                    &admission.task_id,
                    &key,
                )
                .await?
                {
                    if record.outcome != db::WorkUnitIntegrationOutcome::Running {
                        let (state, failure_message) =
                            auto_integration_parent_state(record.outcome);
                        WorkUnitRepo::finish_auto_integration_receipt(
                            &*self.db,
                            db::FinishWorkUnitAutoIntegration {
                                task_id: admission.task_id,
                                idempotency_key: key,
                                state,
                                failure_code: (state
                                    != db::WorkUnitAutoIntegrationState::Succeeded)
                                    .then(|| "automatic_integration_not_succeeded".to_owned()),
                                failure_message,
                                finished_at: now_rfc3339(),
                            },
                        )
                        .await?;
                    } else if let Some(receipt) = WorkUnitRepo::get_auto_integration_receipt_by_key(
                        &*self.db,
                        &admission.task_id,
                        &key,
                    )
                    .await?
                    {
                        self.terminalize_running_automatic_integration(
                            &receipt,
                            "automatic_integration_failed",
                            &error.to_string(),
                        )
                        .await?;
                    }
                } else if WorkUnitRepo::get_auto_integration_receipt_by_key(
                    &*self.db,
                    &admission.task_id,
                    &key,
                )
                .await?
                .is_none()
                {
                    // The failure happened before Git or the parent row was
                    // admitted. Keep that terminal outcome durable under the
                    // same deterministic key so a new tick cannot mint a fresh
                    // automatic attempt.
                    WorkUnitRepo::record_auto_integration_failure(
                        &*self.db,
                        admission,
                        "automatic_integration_failed",
                        &error.to_string(),
                        &now_rfc3339(),
                    )
                    .await?;
                }
                Err(error)
            }
        }
    }

    async fn recover_running_automatic_integration(
        &self,
        receipt: &db::WorkUnitAutoIntegrationReceipt,
    ) -> Result<bool> {
        let Some(parent_id) = receipt.work_unit_integration_id.as_deref() else {
            self.terminalize_running_automatic_integration(
                receipt,
                "automatic_integration_parent_missing",
                "the admitted automatic integration has no parent row",
            )
            .await?;
            return Ok(false);
        };
        let Some(parent) = WorkUnitRepo::get_integration_by_id(&*self.db, parent_id).await? else {
            self.terminalize_running_automatic_integration(
                receipt,
                "automatic_integration_parent_missing",
                "the admitted automatic integration parent row is unavailable",
            )
            .await?;
            return Ok(false);
        };
        if parent.outcome != db::WorkUnitIntegrationOutcome::Running {
            let (state, failure_message) = auto_integration_parent_state(parent.outcome);
            WorkUnitRepo::finish_auto_integration_receipt(
                &*self.db,
                db::FinishWorkUnitAutoIntegration {
                    task_id: receipt.task_id.clone(),
                    idempotency_key: receipt.idempotency_key.clone(),
                    state,
                    failure_code: (state != db::WorkUnitAutoIntegrationState::Succeeded)
                        .then(|| "automatic_integration_not_succeeded".to_owned()),
                    failure_message,
                    finished_at: now_rfc3339(),
                },
            )
            .await?;
            return Ok(state == db::WorkUnitAutoIntegrationState::Succeeded);
        }
        if !WorkUnitRepo::automatic_integration_receipt_authority_is_current(&*self.db, receipt)
            .await?
        {
            self.terminalize_running_automatic_integration(
                receipt,
                "automatic_integration_authority_stale",
                "current authority no longer permits finishing the admitted integration",
            )
            .await?;
            return Ok(false);
        }
        let source = CollaborationActorSource::Human(receipt.caller_user_id.clone());
        let result = self
            .integrate_inner(
                source,
                &receipt.work_unit_id,
                &receipt.execution_id,
                &receipt.idempotency_key,
                None,
                Some(receipt),
            )
            .await;
        match result {
            Ok(_) => {
                self.finish_automatic_integration_from_parent(
                    &receipt.task_id,
                    &receipt.idempotency_key,
                )
                .await
            }
            Err(error) if automatic_integration_admission_race(&error) => {
                tracing::debug!(
                    work_unit_id = %receipt.work_unit_id,
                    %error,
                    "automatic WorkUnit integration recovery remains retryable"
                );
                Ok(false)
            }
            Err(error) => {
                if let Some(record) = WorkUnitRepo::get_integration_by_idempotency(
                    &*self.db,
                    &receipt.task_id,
                    &receipt.idempotency_key,
                )
                .await?
                {
                    if record.outcome != db::WorkUnitIntegrationOutcome::Running {
                        let (state, failure_message) =
                            auto_integration_parent_state(record.outcome);
                        WorkUnitRepo::finish_auto_integration_receipt(
                            &*self.db,
                            db::FinishWorkUnitAutoIntegration {
                                task_id: receipt.task_id.clone(),
                                idempotency_key: receipt.idempotency_key.clone(),
                                state,
                                failure_code: (state
                                    != db::WorkUnitAutoIntegrationState::Succeeded)
                                    .then(|| "automatic_integration_not_succeeded".to_owned()),
                                failure_message,
                                finished_at: now_rfc3339(),
                            },
                        )
                        .await?;
                    } else {
                        self.terminalize_running_automatic_integration(
                            receipt,
                            "automatic_integration_failed",
                            &error.to_string(),
                        )
                        .await?;
                    }
                }
                Err(error)
            }
        }
    }

    async fn finish_automatic_integration_from_parent(
        &self,
        task_id: &str,
        key: &str,
    ) -> Result<bool> {
        let receipt = WorkUnitRepo::get_auto_integration_receipt_by_key(&*self.db, task_id, key)
            .await?
            .ok_or_else(|| invalid("automatic integration receipt is unavailable"))?;
        let parent_id = receipt
            .work_unit_integration_id
            .as_deref()
            .ok_or_else(|| invalid("automatic integration parent is unavailable"))?;
        let parent = WorkUnitRepo::get_integration_by_id(&*self.db, parent_id)
            .await?
            .ok_or_else(|| invalid("automatic integration parent is unavailable"))?;
        if parent.outcome == WorkUnitIntegrationOutcome::Running {
            return Ok(false);
        }
        let (state, failure_message) = auto_integration_parent_state(parent.outcome);
        let finished = WorkUnitRepo::finish_auto_integration_receipt(
            &*self.db,
            db::FinishWorkUnitAutoIntegration {
                task_id: task_id.to_owned(),
                idempotency_key: key.to_owned(),
                state,
                failure_code: (state != db::WorkUnitAutoIntegrationState::Succeeded)
                    .then(|| "automatic_integration_not_succeeded".to_owned()),
                failure_message,
                finished_at: now_rfc3339(),
            },
        )
        .await?;
        Ok(finished.state == db::WorkUnitAutoIntegrationState::Succeeded)
    }

    async fn terminalize_running_automatic_integration(
        &self,
        receipt: &db::WorkUnitAutoIntegrationReceipt,
        failure_code: &str,
        failure_message: &str,
    ) -> Result<()> {
        if receipt.state != db::WorkUnitAutoIntegrationState::Running {
            return Ok(());
        }
        // The process lock proves whether a persisted running operation still
        // has a live owner. Never abandon live cross-process work.
        let _local_lock = self
            .integration_locks
            .acquire(&format!("task-integration:{}", receipt.task_id))
            .await;
        let _process_lock = self
            .integration_operations
            .try_work_unit_cleanup_task_lock(&receipt.task_id)
            .await?
            .ok_or_else(|| {
                ServiceError::Conflict(
                    "the admitted Task integration is still owned by a live process".to_owned(),
                )
            })?;
        // A crash may have left the Git effect ahead of its database outcome.
        // Observe exact child targets under the same locks; never reset target
        // history or call an advanced/unknown target an ordinary failed merge.
        let mut observations = Vec::new();
        if let Some(parent_id) = receipt.work_unit_integration_id.as_deref() {
            for child in WorkUnitRepositoryIntegrationRepo::list_by_work_unit(
                &*self.db,
                &receipt.work_unit_id,
            )
            .await?
            {
                if child.work_unit_integration_id != parent_id {
                    continue;
                }
                if matches!(
                    child.outcome,
                    WorkUnitRepositoryIntegrationOutcome::Success
                        | WorkUnitRepositoryIntegrationOutcome::Unchanged
                ) {
                    observations.push(format!(
                        "repository {} already records a materialized result",
                        child.repo_id
                    ));
                } else if child.outcome == WorkUnitRepositoryIntegrationOutcome::Running {
                    let observed: Result<Option<String>> = async {
                        let workspace =
                            WorkspaceRepo::get_by_id(&*self.db, &child.target_workspace_id)
                                .await?
                                .ok_or_else(|| {
                                    invalid("recovery target Workspace is unavailable")
                                })?;
                        let target = Path::new(&workspace.worktree_path);
                        if git::get_merge_head(target).await?.is_some() {
                            return Ok(Some(
                                "unfinished merge requires explicit reconciliation".to_owned(),
                            ));
                        }
                        match classify_repository_integration_recovery(target, &child).await? {
                            IntegrationRecovery::Materialized(head) => {
                                Ok(Some(format!("exact result materialized at {head}")))
                            }
                            IntegrationRecovery::Mismatch(kind) => {
                                Ok(Some(format!("target requires reconciliation: {kind}")))
                            }
                            IntegrationRecovery::Retry => Ok(None),
                        }
                    }
                    .await;
                    match observed {
                        Ok(Some(detail)) => {
                            observations.push(format!("repository {}: {detail}", child.repo_id))
                        }
                        Ok(None) => {}
                        Err(error) => observations.push(format!(
                            "repository {}: target inspection unavailable: {error}",
                            child.repo_id
                        )),
                    }
                }
            }
        }
        let recovery_required = !observations.is_empty();
        let (failure_code, failure_message) = if recovery_required {
            ("automatic_integration_recovery_required".to_owned(),
             format!("{failure_message}; {}. Preserve the target and reconcile the exact result before retrying.", observations.join("; ")))
        } else {
            (failure_code.to_owned(), failure_message.to_owned())
        };
        let terminal_outcome = if recovery_required {
            WorkUnitIntegrationOutcome::Conflict
        } else {
            WorkUnitIntegrationOutcome::Failed
        };
        let now = now_rfc3339();
        let mut parent_outcome = None;
        if let Some(parent_id) = receipt.work_unit_integration_id.as_deref() {
            if let Some(parent) = WorkUnitRepo::get_integration_by_id(&*self.db, parent_id).await? {
                if parent.outcome == db::WorkUnitIntegrationOutcome::Running {
                    let event = CreateDomainEvent {
                        id: new_uuid_v4(),
                        event_type: if recovery_required {
                            "work_unit.integration_conflicted"
                        } else {
                            "work_unit.integration_failed"
                        }
                        .to_owned(),
                        entity_type: "work_unit_integration".to_owned(),
                        entity_id: parent.id.clone(),
                        actor_type: "system".to_owned(),
                        actor_id: None,
                        scope_type: "task".to_owned(),
                        scope_id: receipt.task_id.clone(),
                        correlation_id: parent.id.clone(),
                        causation_id: None,
                        causation_depth: 0,
                        dedupe_key: Some(format!("work-unit-auto-integration-stale:{}", parent.id)),
                        payload_json: serde_json::json!({
                            "task_id": receipt.task_id,
                            "work_unit_id": receipt.work_unit_id,
                            "integration_id": parent.id,
                            "outcome": terminal_outcome.to_string(),
                            "failure_code": failure_code,
                        })
                        .to_string(),
                        created_at: now.clone(),
                    };
                    match WorkUnitRepo::record_integration(
                        &*self.db,
                        RecordWorkUnitIntegration {
                            id: parent.id.clone(),
                            expected_version: parent.version,
                            outcome: terminal_outcome,
                            target_after_sha: None,
                            conflict_metadata_json: Some(
                                serde_json::json!({
                                    "failure_code": failure_code,
                                    "failure_message": failure_message,
                                })
                                .to_string(),
                            ),
                            finished_at: now.clone(),
                            updated_at: now.clone(),
                        },
                        event,
                    )
                    .await
                    {
                        Ok(write) => parent_outcome = Some(write.record.outcome),
                        Err(db::DbError::VersionConflict) => {
                            parent_outcome =
                                WorkUnitRepo::get_integration_by_id(&*self.db, parent_id)
                                    .await?
                                    .map(|record| record.outcome);
                        }
                        Err(error) => return Err(error.into()),
                    }
                } else {
                    parent_outcome = Some(parent.outcome);
                }
            }
        }
        if parent_outcome == Some(WorkUnitIntegrationOutcome::Running) {
            return Err(ServiceError::Conflict(
                "the admitted Task integration is still owned by a live process".to_owned(),
            ));
        }
        if let Some(parent_id) = receipt.work_unit_integration_id.as_deref() {
            if parent_outcome != Some(WorkUnitIntegrationOutcome::Success) {
                for child in WorkUnitRepositoryIntegrationRepo::list_by_work_unit(
                    &*self.db,
                    &receipt.work_unit_id,
                )
                .await?
                {
                    if child.work_unit_integration_id == parent_id
                        && child.outcome == db::WorkUnitRepositoryIntegrationOutcome::Running
                    {
                        let _ = WorkUnitRepositoryIntegrationRepo::transition(
                            &*self.db,
                            &child.id,
                            child.version,
                            if recovery_required {
                                db::WorkUnitRepositoryIntegrationOutcome::Conflict
                            } else {
                                db::WorkUnitRepositoryIntegrationOutcome::Failed
                            },
                            None,
                            Some(
                                &serde_json::json!({
                                    "failure_code": failure_code,
                                    "failure_message": failure_message,
                                })
                                .to_string(),
                            ),
                            Some(&now),
                            &now,
                        )
                        .await?;
                    }
                }
            }
        }
        let state = match parent_outcome {
            Some(WorkUnitIntegrationOutcome::Success) => {
                db::WorkUnitAutoIntegrationState::Succeeded
            }
            Some(WorkUnitIntegrationOutcome::Conflict) => {
                db::WorkUnitAutoIntegrationState::Conflict
            }
            _ => db::WorkUnitAutoIntegrationState::Failed,
        };
        WorkUnitRepo::finish_auto_integration_receipt(
            &*self.db,
            db::FinishWorkUnitAutoIntegration {
                task_id: receipt.task_id.clone(),
                idempotency_key: receipt.idempotency_key.clone(),
                state,
                failure_code: (state != db::WorkUnitAutoIntegrationState::Succeeded)
                    .then(|| failure_code.to_owned()),
                failure_message: (state != db::WorkUnitAutoIntegrationState::Succeeded)
                    .then(|| failure_message.to_owned()),
                finished_at: now,
            },
        )
        .await?;
        Ok(())
    }

    /// Build the exact immutable provenance of a range-review correction from
    /// its persisted links, triage, rework round and primary attribution.
    /// Ambiguous provenance yields no automatic continuation.
    async fn range_correction_source_for_result(
        &self,
        task_id: &str,
        unit: &db::WorkUnit,
    ) -> Result<Option<db::WorkUnitRangeCorrectionSource>> {
        type RangeCorrectionLinkRow = (
            String,
            String,
            String,
            String,
            i64,
            String,
            String,
            String,
            String,
        );
        let links: Vec<RangeCorrectionLinkRow> = sqlx::query_as(
            "SELECT link.finding_id, link.repo_id, link.report_artifact_id,
                        link.base_commit, round.round, round.idempotency_key,
                        report.report_digest, report.checkpoint_id, report.range_id
                 FROM review_correction_link link
                 JOIN review_rework_round round
                   ON round.report_artifact_id = link.report_artifact_id
                  AND round.task_id = link.task_id
                 JOIN review_range_report report
                   ON report.report_artifact_id = link.report_artifact_id
                  AND report.task_id = link.task_id
                 WHERE link.task_id = ? AND link.correction_work_unit_id = ?
                 ORDER BY link.finding_id",
        )
        .bind(task_id)
        .bind(&unit.id)
        .fetch_all(self.db.pool())
        .await?;
        let Some((
            _,
            repo_id,
            report_artifact_id,
            base_commit,
            rework_round,
            rework_idempotency_key,
            report_digest,
            checkpoint_id,
            range_id,
        )) = links.first()
        else {
            return Ok(None);
        };
        if links.iter().any(
            |(
                _,
                link_repo,
                link_report,
                link_base,
                link_round,
                link_key,
                link_digest,
                link_checkpoint,
                link_range,
            )| {
                link_repo != repo_id
                    || link_report != report_artifact_id
                    || link_base != base_commit
                    || link_round != rework_round
                    || link_key != rework_idempotency_key
                    || link_digest != report_digest
                    || link_checkpoint != checkpoint_id
                    || link_range != range_id
            },
        ) {
            tracing::warn!(
                task_id = %task_id,
                work_unit_id = %unit.id,
                "automatic WorkUnit integration found inconsistent range-correction links"
            );
            return Ok(None);
        }
        let finding_ids = links
            .iter()
            .map(|(finding_id, _, _, _, _, _, _, _, _)| finding_id.clone())
            .collect::<Vec<_>>();
        let triage: Option<(String, String, i64)> = sqlx::query_as(
            "SELECT decision_digest, execution_id, authorization_version
             FROM task_review_triage
             WHERE review_report_artifact_id = ? AND task_id = ?",
        )
        .bind(report_artifact_id)
        .bind(task_id)
        .fetch_optional(self.db.pool())
        .await?;
        if let Some((_, triage_execution_id, triage_authorization_version)) = triage.as_ref() {
            let triaged_findings: i64 = sqlx::query_scalar(
                "SELECT COUNT(DISTINCT finding_id)
                 FROM review_finding_triage
                 WHERE report_artifact_id = ? AND task_id = ?
                   AND execution_id = ? AND authorization_version = ?
                   AND finding_id IN (SELECT value FROM json_each(?))",
            )
            .bind(report_artifact_id)
            .bind(task_id)
            .bind(triage_execution_id)
            .bind(triage_authorization_version)
            .bind(serde_json::to_string(&finding_ids).map_err(|error| {
                ServiceError::invalid_operation(format!(
                    "range correction findings could not be encoded: {error}"
                ))
            })?)
            .fetch_one(self.db.pool())
            .await?;
            if triaged_findings != finding_ids.len() as i64 {
                tracing::warn!(
                    task_id = %task_id,
                    work_unit_id = %unit.id,
                    "automatic WorkUnit integration found incomplete range triage"
                );
                return Ok(None);
            }
        }
        let mut authors = std::collections::BTreeSet::new();
        for finding_id in &finding_ids {
            type AttributedAuthor = (String, Option<String>, Option<String>, Option<String>);
            let author: Option<AttributedAuthor> = sqlx::query_as(
                "SELECT location.attributed_work_unit_id,
                            location.attributed_execution_id,
                            location.attributed_actor_kind,
                            location.attributed_actor_id
                     FROM review_finding_location location
                     LEFT JOIN work_unit_repository_integration integration
                       ON integration.id = location.attributed_integration_id
                      AND integration.task_id = location.task_id
                     WHERE location.finding_id = ? AND location.task_id = ?
                       AND location.attribution_kind = 'work_unit'
                       AND location.attributed_work_unit_id IS NOT NULL
                     ORDER BY location.attributed_line_count DESC,
                              COALESCE(integration.started_at, '') DESC,
                              COALESCE(location.attributed_integration_id, '') DESC,
                              location.ordinal
                     LIMIT 1",
            )
            .bind(finding_id)
            .bind(task_id)
            .fetch_optional(self.db.pool())
            .await?;
            if let Some(author) = author {
                authors.insert(author);
            }
        }
        if authors.len() > 1 {
            tracing::warn!(
                task_id = %task_id,
                work_unit_id = %unit.id,
                "automatic WorkUnit integration found multiple range-correction authors"
            );
            return Ok(None);
        }
        let (author_work_unit_id, author_execution_id, author_actor_kind, author_actor_id) =
            authors
                .into_iter()
                .next()
                .map(|(work_unit_id, execution_id, actor_kind, actor_id)| {
                    (Some(work_unit_id), execution_id, actor_kind, actor_id)
                })
                .unwrap_or((None, None, None, None));
        let (triage_decision_digest, triage_execution_id, triage_authorization_version) = triage
            .map(|(digest, execution_id, authorization_version)| {
                (
                    Some(digest),
                    Some(execution_id),
                    Some(authorization_version),
                )
            })
            .unwrap_or((None, None, None));
        let mut source = db::WorkUnitRangeCorrectionSource {
            id: format!("range-correction:{task_id}:{}", unit.id),
            task_id: task_id.to_owned(),
            work_unit_id: unit.id.clone(),
            work_unit_version: unit.version,
            report_artifact_id: report_artifact_id.clone(),
            report_digest: report_digest.clone(),
            checkpoint_id: checkpoint_id.clone(),
            range_id: range_id.clone(),
            triage_decision_digest,
            triage_execution_id,
            triage_authorization_version,
            rework_round: *rework_round,
            rework_idempotency_key: rework_idempotency_key.clone(),
            author_work_unit_id,
            author_execution_id,
            author_actor_kind,
            author_actor_id,
            repo_id: repo_id.clone(),
            base_commit: base_commit.clone(),
            finding_ids,
            source_digest: String::new(),
            created_at: now_rfc3339(),
        };
        source.source_digest = source.canonical_digest().map_err(|error| {
            ServiceError::invalid_operation(format!(
                "range correction source digest could not be encoded: {error}"
            ))
        })?;
        Ok(Some(source))
    }

    /// Resolve the one exact current source for an automatic continuation, or
    /// `None` when this WorkUnit is not a plan/quality/rework/range-correction
    /// result under the current `prepare_and_execute` authorization. This
    /// preflight is repeated under the repository admission transaction before
    /// any Git effect.
    pub(crate) async fn auto_integration_admission(
        &self,
        work_unit_id: &str,
    ) -> Result<Option<db::AdmitWorkUnitAutoIntegration>> {
        let Some(unit) = WorkUnitRepo::get_by_id(&*self.db, work_unit_id).await? else {
            return Ok(None);
        };
        if unit.status != WorkUnitStatus::Completed || !unit.requires_integration {
            return Ok(None);
        }
        let Some(task) = TaskRepo::get_by_id(&*self.db, &unit.task_id, false).await? else {
            return Ok(None);
        };
        let Some(dispatch) = db::TaskLifecycleRepo::get_task_dispatch(&*self.db, &task.id).await?
        else {
            return Ok(None);
        };
        if dispatch.state != db::TaskDispatchState::Running || dispatch.requested_by_kind != "human"
        {
            return Ok(None);
        }
        let Some(caller_user_id) = dispatch.requested_by_id.clone() else {
            return Ok(None);
        };
        let caller_can_write: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM task task
                JOIN project_member member
                  ON member.project_id = task.project_id AND member.user_id = ?
                 AND member.role IN ('owner', 'admin', 'member')
                WHERE task.id = ? AND task.deleted_at IS NULL
            )",
        )
        .bind(&caller_user_id)
        .bind(&task.id)
        .fetch_one(self.db.pool())
        .await?;
        if !caller_can_write {
            return Ok(None);
        }
        let Some(lifecycle) =
            db::TaskLifecycleRepo::get_task_lifecycle(&*self.db, &task.id).await?
        else {
            return Ok(None);
        };
        if !matches!(
            lifecycle.state,
            db::TaskLifecycleState::Backlog
                | db::TaskLifecycleState::Ready
                | db::TaskLifecycleState::Active
        ) {
            return Ok(None);
        }
        let Some(coordination) =
            db::TaskCoordinationRepo::get_task_coordination(&*self.db, &task.id).await?
        else {
            return Ok(None);
        };
        if coordination.mode != db::TaskCoordinationMode::PrepareAndExecute
            || coordination.revoked_at.is_some()
            || coordination.team_stale
        {
            return Ok(None);
        }
        let envelope = match serde_json::from_str::<crate::task_coordination::CoordinationEnvelope>(
            &coordination.envelope_json,
        ) {
            Ok(envelope) => envelope,
            Err(error) => {
                tracing::warn!(
                    task_id = %task.id,
                    %error,
                    "automatic WorkUnit integration found an unreadable coordination envelope"
                );
                return Ok(None);
            }
        };
        if !envelope.allow_repository_write || !envelope.allow_integration {
            return Ok(None);
        }
        let execution_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM execution
             WHERE task_id = ? AND work_unit_id = ? AND work_unit_version = ?
               AND status = 'completed'
             ORDER BY created_at, id",
        )
        .bind(&task.id)
        .bind(&unit.id)
        .bind(unit.version - 1)
        .fetch_all(self.db.pool())
        .await?;
        let execution_id = match execution_ids.as_slice() {
            [execution_id] => execution_id.clone(),
            [] => return Ok(None),
            _ => {
                tracing::warn!(
                    task_id = %task.id,
                    work_unit_id = %unit.id,
                    "automatic WorkUnit integration refused an ambiguous completed result"
                );
                return Ok(None);
            }
        };
        let mut plan_sources = Vec::new();
        let materializations: Vec<(String, String, String, String, i64, i64, i64)> =
            sqlx::query_as(
                "SELECT materialization.id, materialization.receipt_digest,
                        materialization.plan_artifact_id, materialization.plan_digest,
                        plan.version, plan.authorization_version,
                        materialization.authorization_version
                 FROM task_coordination_materialization materialization
                 JOIN task_coordination_plan plan
                   ON plan.artifact_id = materialization.plan_artifact_id
                  AND plan.task_id = materialization.task_id
                 WHERE materialization.task_id = ?
                   AND materialization.authorization_version = ?
                   AND plan.state = 'materialized'
                   AND EXISTS (
                       SELECT 1 FROM json_each(materialization.work_unit_ids_json) member
                       WHERE member.value = ?
                   )
                 ORDER BY materialization.created_at, materialization.id",
            )
            .bind(&task.id)
            .bind(coordination.authorization_version)
            .bind(&unit.id)
            .fetch_all(self.db.pool())
            .await?;
        for (
            materialization_id,
            receipt_digest,
            plan_artifact_id,
            plan_digest,
            plan_version,
            plan_authorization_version,
            materialization_authorization_version,
        ) in materializations
        {
            let authorization_binding_id = if plan_authorization_version
                == materialization_authorization_version
            {
                None
            } else {
                db::TaskCoordinationRepo::get_task_coordination_plan_authorization_binding(
                    &*self.db,
                    &plan_artifact_id,
                    materialization_authorization_version,
                )
                .await?
                .filter(|binding| {
                    binding.task_id == task.id
                        && binding.plan_digest == plan_digest
                        && binding.plan_version.checked_add(1) == Some(plan_version)
                        && binding.plan_authorization_version == plan_authorization_version
                        && binding.authorization_version == materialization_authorization_version
                        && binding.team_digest == coordination.team_digest
                        && binding.envelope_digest == coordination.envelope_digest
                })
                .map(|binding| binding.id)
            };
            if plan_authorization_version != materialization_authorization_version
                && authorization_binding_id.is_none()
            {
                tracing::warn!(
                    task_id = %task.id,
                    work_unit_id = %unit.id,
                    plan_artifact_id = %plan_artifact_id,
                    "automatic WorkUnit integration found no compatible plan authorization binding"
                );
                continue;
            }
            plan_sources.push(db::WorkUnitAutoIntegrationSource {
                kind: db::WorkUnitAutoIntegrationSourceKind::PlanMaterialization,
                id: materialization_id,
                version: Some(plan_version),
                digest: receipt_digest,
                plan_artifact_id: Some(plan_artifact_id),
                plan_digest: Some(plan_digest),
                authorization_binding_id,
                range_correction: None,
            });
        }
        let quality_requests: Vec<(String, i64, String, String, String, String)> = sqlx::query_as(
            "SELECT id, version, request_digest, source_kind, source_id, category
                 FROM task_quality_request
                 WHERE task_id = ? AND work_unit_id = ?
                   AND state IN ('work_created', 'running', 'resolved')
                 ORDER BY created_at, id",
        )
        .bind(&task.id)
        .bind(&unit.id)
        .fetch_all(self.db.pool())
        .await?;
        let mut quality_origins = Vec::new();
        for (id, version, request_digest, source_kind, source_id, category) in quality_requests {
            quality_origins.push((
                db::WorkUnitAutoIntegrationSource {
                    kind: db::WorkUnitAutoIntegrationSourceKind::QualityRequest,
                    id,
                    version: Some(version),
                    digest: request_digest,
                    plan_artifact_id: None,
                    plan_digest: None,
                    authorization_binding_id: None,
                    range_correction: None,
                },
                source_kind,
                source_id,
                category,
            ));
        }
        let rework_intents: Vec<(String, i64, String, String, String, Option<String>)> =
            sqlx::query_as(
                "SELECT id, rework_round, review_report_artifact_id,
                        reviewed_work_unit_id, idempotency_key, correction_work_unit_id
                 FROM task_rework_automation_intent
                 WHERE task_id = ? AND state = 'completed'
                   AND (correction_work_unit_id = ? OR review_work_unit_id = ?)
                 ORDER BY created_at, id",
            )
            .bind(&task.id)
            .bind(&unit.id)
            .bind(&unit.id)
            .fetch_all(self.db.pool())
            .await?;
        struct ReworkOrigin {
            id: String,
            round: i64,
            report_id: String,
            reviewed_work_unit_id: String,
            intent_key: String,
            correction_work_unit_id: Option<String>,
        }
        let mut rework_origins = Vec::new();
        for (id, round, report_id, reviewed_work_unit_id, intent_key, correction_work_unit_id) in
            rework_intents
        {
            rework_origins.push(ReworkOrigin {
                id,
                round,
                report_id,
                reviewed_work_unit_id,
                intent_key,
                correction_work_unit_id,
            });
        }
        let range_sources = self
            .range_correction_source_for_result(&task.id, &unit)
            .await?
            .into_iter()
            .collect::<Vec<_>>();
        if !range_sources.is_empty()
            && (!plan_sources.is_empty()
                || !quality_origins.is_empty()
                || !rework_origins.is_empty())
        {
            tracing::warn!(
                task_id = %task.id,
                work_unit_id = %unit.id,
                "automatic WorkUnit integration refused unrelated range-correction provenance"
            );
            return Ok(None);
        }
        let source = if plan_sources.len() > 1
            || quality_origins.len() > 1
            || rework_origins.len() > 1
            || range_sources.len() > 1
        {
            tracing::warn!(
                task_id = %task.id,
                work_unit_id = %unit.id,
                plan_sources = plan_sources.len(),
                quality_sources = quality_origins.len(),
                rework_sources = rework_origins.len(),
                range_sources = range_sources.len(),
                "automatic WorkUnit integration refused multiple origins of one kind"
            );
            return Ok(None);
        } else if let Some(plan_source) = plan_sources.pop() {
            if !quality_origins.is_empty() || !rework_origins.is_empty() {
                tracing::warn!(
                    task_id = %task.id,
                    work_unit_id = %unit.id,
                    "automatic WorkUnit integration refused unrelated plan and correction provenance"
                );
                return Ok(None);
            }
            plan_source
        } else if let Some(rework) = rework_origins.pop() {
            let coherent_quality = quality_origins.first();
            if let Some(quality) = coherent_quality {
                let coherent = rework.correction_work_unit_id.as_deref() == Some(unit.id.as_str())
                    && quality.1 == "review_report"
                    && quality.2 == rework.report_id
                    && quality.3 == "delivery_correction";
                if !coherent {
                    tracing::warn!(
                        task_id = %task.id,
                        work_unit_id = %unit.id,
                        quality_request_id = %quality.0.id,
                        "automatic WorkUnit integration refused an unrelated quality and rework link"
                    );
                    return Ok(None);
                }
            }
            let digest = hex::encode(Sha256::digest(
                serde_json::to_vec(&serde_json::json!({
                    "source_kind": "rework_intent",
                    "intent_id": rework.id,
                    "task_id": task.id,
                    "review_report_artifact_id": rework.report_id,
                    "reviewed_work_unit_id": rework.reviewed_work_unit_id,
                    "work_unit_id": unit.id,
                    "rework_round": rework.round,
                    "intent_idempotency_key": rework.intent_key,
                    "coherent_quality_request_id": coherent_quality.map(|origin| origin.0.id.as_str()),
                    "coherent_quality_request_version": coherent_quality.and_then(|origin| origin.0.version),
                    "coherent_quality_request_digest": coherent_quality.map(|origin| origin.0.digest.as_str()),
                }))
                .map_err(|error| {
                    ServiceError::invalid_operation(format!(
                        "automatic rework source could not be encoded: {error}"
                    ))
                })?,
            ));
            db::WorkUnitAutoIntegrationSource {
                kind: db::WorkUnitAutoIntegrationSourceKind::ReworkIntent,
                id: rework.id,
                version: Some(rework.round),
                digest,
                plan_artifact_id: None,
                plan_digest: None,
                authorization_binding_id: None,
                range_correction: None,
            }
        } else if let Some(range) = range_sources.into_iter().next() {
            db::WorkUnitAutoIntegrationSource {
                kind: db::WorkUnitAutoIntegrationSourceKind::RangeCorrection,
                id: range.id.clone(),
                version: Some(range.rework_round),
                digest: range.source_digest.clone(),
                plan_artifact_id: None,
                plan_digest: None,
                authorization_binding_id: None,
                range_correction: Some(range),
            }
        } else if let Some((source, _, _, _)) = quality_origins.pop() {
            source
        } else {
            return Ok(None);
        };
        let idempotency_key = format!(
            "auto-integration:v1:{}:{}:{}:{}",
            source.kind, source.id, unit.id, execution_id
        );
        Ok(Some(db::AdmitWorkUnitAutoIntegration {
            receipt_id: new_uuid_v4(),
            task_id: task.id,
            work_unit_id: unit.id,
            work_unit_version: unit.version,
            execution_id,
            idempotency_key,
            authorization_version: coordination.authorization_version,
            team_digest: coordination.team_digest,
            envelope_digest: coordination.envelope_digest,
            envelope_allows_repository_write: envelope.allow_repository_write,
            envelope_allows_integration: envelope.allow_integration,
            caller_user_id,
            dispatch_version: dispatch.version,
            lifecycle_version: lifecycle.version,
            lifecycle_state: lifecycle.state.to_string(),
            source,
            created_at: now_rfc3339(),
        }))
    }

    async fn integrate_inner(
        &self,
        source: CollaborationActorSource,
        work_unit_id: &str,
        execution_id: &str,
        idempotency_key: &str,
        automatic_admission: Option<db::AdmitWorkUnitAutoIntegration>,
        recovery_receipt: Option<&db::WorkUnitAutoIntegrationReceipt>,
    ) -> Result<WorkUnitIntegrationBatch> {
        let (task, actor) = self.authorize_work_unit(&source, work_unit_id).await?;
        let unit = WorkUnitRepo::get_by_id(&*self.db, work_unit_id)
            .await?
            .ok_or_else(|| not_found("work_unit", work_unit_id))?;
        if unit.status != WorkUnitStatus::Completed || !unit.requires_integration {
            return Err(invalid("WorkUnit is not awaiting repository integration"));
        }
        let execution_task_id = ExecutionRepo::get_task_id(&*self.db, execution_id)
            .await?
            .ok_or_else(|| not_found("execution", execution_id))?;
        if execution_task_id != task.id {
            return Err(not_found("execution", execution_id));
        }
        let execution = ExecutionRepo::get_by_id(&*self.db, execution_id)
            .await?
            .ok_or_else(|| not_found("execution", execution_id))?;
        if execution.work_unit_id.as_deref() != Some(work_unit_id)
            || execution.status != ExecutionStatus::Completed
            || execution.work_unit_version != Some(unit.version - 1)
        {
            return Err(invalid(
                "Integration requires the completed Execution admitted for this WorkUnit revision",
            ));
        }
        self.verify_integration_recovery_result(work_unit_id, execution_id)
            .await?;
        let repository_revision =
            TaskRepositorySetRepo::get_for_work_unit(&*self.db, work_unit_id, &task.id)
                .await?
                .ok_or_else(|| invalid("WorkUnit has no pinned repository-set revision"))?;
        let selected_repo_ids = WorkUnitRepo::list_repository_ids(&*self.db, work_unit_id).await?;
        let repositories = order_work_unit_integration_repositories(
            &repository_revision.repositories,
            &selected_repo_ids,
        )?;
        if repositories.is_empty() {
            return Err(invalid(
                "WorkUnit integration has no writable repositories in its pinned scope",
            ));
        }
        let repository_count = repositories.len();
        let execution_results =
            ExecutionRepo::list_repository_results(&*self.db, execution_id).await?;
        let mut prepared = Vec::with_capacity(repository_count);
        for repository in &repositories {
            let result = execution_results
                .iter()
                .find(|result| result.repo_id == repository.repo_id);
            let (source_workspace_id, source_sha, result_snapshot_digest) =
                match result {
                    Some(result) => (
                        result.workspace_id.clone(),
                        result.after_sha.clone().ok_or_else(|| {
                            invalid("WorkUnit repository result has no result SHA")
                        })?,
                        result.snapshot_digest.as_deref(),
                    ),
                    None if prepared.is_empty()
                        && repository_count == 1
                        && task.repo_id.as_deref() == Some(repository.repo_id.as_str()) =>
                    {
                        // Preserve the 0.9.1 scalar Execution representation for
                        // the historical one-repository path. M2 and later writes
                        // normally have an exact repository-result row.
                        (
                            execution.workspace_id.clone().ok_or_else(|| {
                                invalid("WorkUnit Execution has no exact Workspace")
                            })?,
                            execution
                                .after_sha
                                .clone()
                                .ok_or_else(|| invalid("WorkUnit Execution has no result SHA"))?,
                            None,
                        )
                    }
                    None => {
                        return Err(invalid(format!(
                            "WorkUnit Execution has no exact result for repository {}",
                            repository.repo_id
                        )));
                    }
                };
            let source_workspace = WorkspaceRepo::get_by_id(&*self.db, &source_workspace_id)
                .await?
                .filter(|workspace| {
                    workspace.task_id == task.id
                        && workspace.repo_id == repository.repo_id
                        && workspace.status == WorkspaceStatus::Ready
                })
                .ok_or_else(|| not_found("workspace", source_workspace_id.clone()))?;
            let scope = WorkUnitWorkspaceRepo::get_scope_by_id(&*self.db, &source_workspace_id)
                .await?
                .ok_or_else(|| not_found("workspace", source_workspace_id.clone()))?;
            if scope.kind != WorkspaceScopeKind::WorkUnit
                || scope.work_unit_id.as_deref() != Some(work_unit_id)
                || scope.repo_id != repository.repo_id
            {
                return Err(not_found("workspace", source_workspace_id));
            }
            let observed_sha =
                git::get_current_sha(Path::new(&source_workspace.worktree_path)).await?;
            if observed_sha != source_sha {
                return Err(invalid(
                    "WorkUnit repository Workspace no longer matches its exact result commit",
                ));
            }
            if let Some(expected_snapshot) = result_snapshot_digest {
                let observed_snapshot =
                    crate::ValidationService::snapshot_digest(&source_workspace.worktree_path)
                        .await?;
                if observed_snapshot != expected_snapshot {
                    return Err(invalid(
                        "WorkUnit repository Workspace no longer matches its exact result snapshot",
                    ));
                }
            }
            let target_workspace = prepare_integration_workspace_for_repository(
                &self.db,
                &self.workspace_root,
                &task,
                &repository.repo_id,
                Some(Arc::clone(&self.repo_cache_locks)),
            )
            .await?;
            prepared.push(PreparedRepositoryIntegration {
                repo_id: repository.repo_id.clone(),
                source_workspace,
                source_sha,
                base_sha: target_workspace.before_sha.clone(),
                target_workspace,
            });
        }
        let first = prepared
            .first()
            .ok_or_else(|| invalid("WorkUnit integration has no repository result"))?;
        let previous =
            WorkUnitRepo::get_integration_by_idempotency(&*self.db, &task.id, idempotency_key)
                .await?;
        if let Some(previous) = previous.as_ref() {
            validate_integration_replay(
                previous,
                work_unit_id,
                execution_id,
                &first.source_sha,
                &first.source_workspace.id,
            )?;
            if matches!(
                previous.outcome,
                WorkUnitIntegrationOutcome::Conflict
                    | WorkUnitIntegrationOutcome::Failed
                    | WorkUnitIntegrationOutcome::Rejected
            ) {
                let mut items = self
                    .repository_integration_results(&previous.id, work_unit_id, &prepared)
                    .await?;
                if items.is_empty()
                    && repository_count == 1
                    && prepared[0].repo_id == task.repo_id.as_deref().unwrap_or_default()
                {
                    let outcome = match previous.outcome {
                        WorkUnitIntegrationOutcome::Conflict => "conflict",
                        WorkUnitIntegrationOutcome::Rejected
                        | WorkUnitIntegrationOutcome::Failed => "failed",
                        WorkUnitIntegrationOutcome::Running
                        | WorkUnitIntegrationOutcome::Success => unreachable!(),
                    };
                    items.push(legacy_parent_repository_result(
                        previous,
                        &prepared[0].repo_id,
                        outcome,
                    ));
                }
                self.enqueue_after_integration_checks(&task, &items).await;
                return Ok(WorkUnitIntegrationBatch {
                    task_id: task.id,
                    work_unit_id: work_unit_id.to_owned(),
                    repository_revision: repository_revision.revision,
                    items,
                });
            }
            if previous.outcome == WorkUnitIntegrationOutcome::Success {
                let mut items = self
                    .repository_integration_results(&previous.id, work_unit_id, &prepared)
                    .await?;
                // V183 preserves historical single-repository parent rows and
                // does not synthesize child rows for them. Keep replaying that
                // exact 0.9.1 result as a one-item batch.
                if items.is_empty()
                    && repository_count == 1
                    && prepared[0].repo_id == task.repo_id.as_deref().unwrap_or_default()
                {
                    let base_sha = prepared[0]
                        .base_sha
                        .as_deref()
                        .unwrap_or(&previous.target_before_sha);
                    let outcome = if git::get_diff(
                        Path::new(&prepared[0].target_workspace.worktree_path),
                        base_sha,
                    )
                    .await?
                    .is_empty()
                    {
                        "unchanged"
                    } else {
                        "success"
                    };
                    items.push(legacy_parent_repository_result(
                        previous,
                        &prepared[0].repo_id,
                        outcome,
                    ));
                }
                self.enqueue_after_integration_checks(&task, &items).await;
                return Ok(WorkUnitIntegrationBatch {
                    task_id: task.id,
                    work_unit_id: work_unit_id.to_owned(),
                    repository_revision: repository_revision.revision,
                    items,
                });
            }
        }

        let operation_owner = previous
            .as_ref()
            .map(|integration| integration.id.clone())
            .unwrap_or_else(new_uuid_v4);
        let integration_lock_id = format!("task-integration:{}", task.id);
        let _local_lock = self.integration_locks.acquire(&integration_lock_id).await;
        let operation = self
            .integration_operations
            .acquire(
                &task.id,
                db::TaskIntegrationOperationKind::WorkUnitIntegration,
                &operation_owner,
            )
            .await?;

        let result = async {
            // Recovery may have waited while another process terminalized this
            // receipt. Revalidate under both canonical locks before any Git
            // effect. This is the recovery admission point; an operation that
            // passes it may finish while a later pause waits for its owner.
            if let Some(recovery) = recovery_receipt {
                let current = WorkUnitRepo::get_auto_integration_receipt_by_key(
                    &*self.db,
                    &task.id,
                    idempotency_key,
                )
                .await?
                .ok_or_else(|| invalid("automatic recovery receipt is unavailable"))?;
                if current.id != recovery.id || current.state.is_terminal() {
                    return Err(ServiceError::Conflict(
                        "automatic recovery receipt is no longer running".to_owned(),
                    ));
                }
                if !WorkUnitRepo::automatic_integration_receipt_authority_is_current(
                    &*self.db, &current,
                )
                .await?
                {
                    return Err(invalid(
                        "automatic integration recovery authority changed before Git admission",
                    ));
                }
            }
            let existing =
                WorkUnitRepo::get_integration_by_idempotency(&*self.db, &task.id, idempotency_key)
                    .await?;
            let record = if let Some(existing) = existing {
                validate_integration_replay(
                    &existing,
                    work_unit_id,
                    execution_id,
                    &first.source_sha,
                    &first.source_workspace.id,
                )?;
                if existing.target_workspace_id != first.target_workspace.id {
                    return Err(db::DbError::IdempotencyConflict.into());
                }
                existing
            } else {
                let target_path = Path::new(&first.target_workspace.worktree_path);
                if !git::is_worktree_clean(target_path).await? {
                    return Err(invalid(
                        "Task integration workspace has uncommitted changes",
                    ));
                }
                let target_before_sha = git::get_current_sha(target_path).await?;
                let now = now_rfc3339();
                let event = self.event(
                    "work_unit.integration_started",
                    "work_unit_integration",
                    &operation_owner,
                    &task,
                    &actor,
                    serde_json::json!({
                        "task_id": task.id,
                        "work_unit_id": work_unit_id,
                        "integration_id": operation_owner
                    }),
                    &now,
                    &source,
                );
                let integration_input = CreateWorkUnitIntegration {
                    id: operation_owner.clone(),
                    task_id: task.id.clone(),
                    work_unit_id: work_unit_id.to_owned(),
                    execution_id: execution_id.to_owned(),
                    source_workspace_id: first.source_workspace.id.clone(),
                    source_branch: first.source_workspace.branch.clone(),
                    source_sha: first.source_sha.clone(),
                    target_workspace_id: first.target_workspace.id.clone(),
                    target_branch: first.target_workspace.branch.clone(),
                    target_before_sha,
                    operation_idempotency_key: idempotency_key.to_owned(),
                    started_at: now.clone(),
                    created_at: now,
                };
                let write = if let Some(admission) = automatic_admission.as_ref() {
                    let write = WorkUnitRepo::begin_automatic_integration(
                        &*self.db,
                        integration_input,
                        admission.clone(),
                        event,
                    )
                    .await?;
                    self.domain_events
                        .publish_committed(&write.integration.event);
                    write.integration.record
                } else {
                    let write =
                        WorkUnitRepo::begin_integration(&*self.db, integration_input, event)
                            .await?;
                    self.domain_events.publish_committed(&write.event);
                    write.record
                };
                write
            };
            // The same key may have completed while this request waited for
            // serialization. Reuse its facts; never merge a terminal parent.
            if record.outcome != WorkUnitIntegrationOutcome::Running {
                let items = self
                    .repository_integration_results(&record.id, work_unit_id, &prepared)
                    .await?;
                return Ok((record.clone(), items, Some(record)));
            }
            let mut items = Vec::with_capacity(prepared.len());
            let mut parent_result = None;
            for item in &prepared {
                let _workspace_guard = self
                    .integration_locks
                    .acquire(&item.target_workspace.id)
                    .await;
                let existing_child = WorkUnitRepositoryIntegrationRepo::get_by_parent_and_repo(
                    &*self.db,
                    &record.id,
                    &item.repo_id,
                )
                .await?;
                let was_terminal_before_retry = existing_child.as_ref().is_some_and(|child| {
                    matches!(
                        child.outcome,
                        WorkUnitRepositoryIntegrationOutcome::Conflict
                            | WorkUnitRepositoryIntegrationOutcome::Failed
                            | WorkUnitRepositoryIntegrationOutcome::Rejected
                            | WorkUnitRepositoryIntegrationOutcome::Unchanged
                    )
                });
                let child = self
                    .prepare_repository_integration(
                        &task,
                        &actor,
                        &source,
                        &unit,
                        execution_id,
                        repository_revision.revision,
                        &record,
                        item,
                    )
                    .await?;
                let result = self
                    .integrate_repository(&task, &actor, &source, item, child)
                    .await?;
                let should_stop = matches!(result.outcome.as_str(), "conflict" | "failed");
                items.push(result);
                if should_stop
                    && integration_failure_should_stop_batch(
                        &items
                            .last()
                            .expect("just appended repository result")
                            .outcome,
                        was_terminal_before_retry,
                    )
                {
                    break;
                }
            }
            if items.len() == prepared.len()
                && items
                    .iter()
                    .all(|item| matches!(item.outcome.as_str(), "success" | "unchanged"))
            {
                let primary_result = items
                    .iter()
                    .find(|item| Some(item.repo_id.as_str()) == task.repo_id.as_deref())
                    .or_else(|| items.first())
                    .ok_or_else(|| invalid("WorkUnit integration returned no repository items"))?;
                let updated_parent = self
                    .record_integration_outcome(
                        &record,
                        &task,
                        &actor,
                        &source,
                        work_unit_id,
                        WorkUnitIntegrationOutcome::Success,
                        primary_result.after_sha.clone(),
                        None,
                    )
                    .await?;
                parent_result = Some(updated_parent);
            } else if prepared.len() == 1 {
                let single_result = items
                    .first()
                    .ok_or_else(|| invalid("single-repository integration returned no result"))?;
                let parent_outcome = match single_result.outcome.as_str() {
                    "conflict" => Some(WorkUnitIntegrationOutcome::Conflict),
                    "failed" => Some(WorkUnitIntegrationOutcome::Failed),
                    _ => None,
                };
                if let Some(parent_outcome) = parent_outcome {
                    if record.outcome == WorkUnitIntegrationOutcome::Running {
                        let child = WorkUnitRepositoryIntegrationRepo::get_by_parent_and_repo(
                            &*self.db,
                            &record.id,
                            &single_result.repo_id,
                        )
                        .await?
                        .ok_or_else(|| {
                            invalid("single-repository integration child result is missing")
                        })?;
                        parent_result = Some(
                            self.record_integration_outcome(
                                &record,
                                &task,
                                &actor,
                                &source,
                                work_unit_id,
                                parent_outcome,
                                None,
                                child.conflict_metadata_json,
                            )
                            .await?,
                        );
                    } else {
                        // Keep the terminal scalar parent outcome on historical
                        // single-repository replays, matching the 0.9.1 row and
                        // response contract.
                        parent_result = Some(record.clone());
                    }
                }
            }
            Ok::<_, ServiceError>((record, items, parent_result))
        }
        .await;

        let operation_status = match &result {
            Ok((_, _, Some(parent))) if parent.outcome == WorkUnitIntegrationOutcome::Success => {
                db::TaskIntegrationOperationStatus::Succeeded
            }
            Ok((_, _, Some(parent))) if parent.outcome == WorkUnitIntegrationOutcome::Conflict => {
                db::TaskIntegrationOperationStatus::Conflict
            }
            Ok((_, _, Some(_))) => db::TaskIntegrationOperationStatus::Failed,
            Ok((_, items, None)) if items.iter().any(|item| item.outcome == "conflict") => {
                db::TaskIntegrationOperationStatus::Conflict
            }
            Ok((_, items, None)) if items.iter().any(|item| item.outcome == "failed") => {
                db::TaskIntegrationOperationStatus::Failed
            }
            Err(ServiceError::Db(db::DbError::WorkUnitIntegrationAlreadySucceeded)) => {
                db::TaskIntegrationOperationStatus::Succeeded
            }
            Ok(_) | Err(_) => db::TaskIntegrationOperationStatus::Failed,
        };
        let finish_result = operation.finish(operation_status).await;
        match (result, finish_result) {
            (Ok((parent, items, _)), Ok(_)) => {
                self.enqueue_after_integration_checks(&task, &items).await;
                Ok(WorkUnitIntegrationBatch {
                    task_id: parent.task_id,
                    work_unit_id: parent.work_unit_id,
                    repository_revision: repository_revision.revision,
                    items,
                })
            }
            (Ok(_), Err(error)) => Err(error),
            (Err(error), _) => Err(error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_repository_integration(
        &self,
        task: &Task,
        actor: &ActorRef,
        source: &CollaborationActorSource,
        unit: &WorkUnit,
        execution_id: &str,
        repository_revision: i64,
        parent: &WorkUnitIntegration,
        item: &PreparedRepositoryIntegration,
    ) -> Result<WorkUnitRepositoryIntegration> {
        if let Some(existing) = WorkUnitRepositoryIntegrationRepo::get_by_parent_and_repo(
            &*self.db,
            &parent.id,
            &item.repo_id,
        )
        .await?
        {
            validate_repository_integration_replay(
                &existing,
                parent,
                unit,
                execution_id,
                repository_revision,
                item,
            )?;
            self.ensure_repository_integration_event(task, actor, source, &existing)
                .await?;
            return Ok(existing);
        }
        let target_path = Path::new(&item.target_workspace.worktree_path);
        if !git::is_worktree_clean(target_path).await? {
            let exact_legacy_interrupted_merge = task.repo_id.as_deref()
                == Some(item.repo_id.as_str())
                && item.target_workspace.id == parent.target_workspace_id
                && item.source_sha == parent.source_sha
                && git::get_merge_head(target_path).await?.as_deref()
                    == Some(item.source_sha.as_str())
                && git::get_current_sha(target_path).await? == parent.target_before_sha;
            if !exact_legacy_interrupted_merge {
                return Err(invalid(format!(
                    "Task integration workspace for repository {} has uncommitted changes",
                    item.repo_id
                )));
            }
            git::abort_merge(target_path).await.map_err(|error| {
                invalid(format!(
                    "interrupted legacy Task integration could not be aborted safely: {error}"
                ))
            })?;
            if git::get_current_sha(target_path).await? != parent.target_before_sha
                || !git::is_worktree_clean(target_path).await?
            {
                return Err(invalid(
                    "interrupted legacy Task integration did not restore its exact clean target",
                ));
            }
        }
        // The scalar parent remains the exact 0.9.1 target pin for its primary
        // repository. Do not replace it with a later HEAD during recovery: an
        // unrelated target commit between parent admission and child creation
        // must be recorded as a mismatch, not adopted as the new baseline.
        let target_before_sha = if task.repo_id.as_deref() == Some(item.repo_id.as_str()) {
            parent.target_before_sha.clone()
        } else {
            git::get_current_sha(target_path).await?
        };
        let now = now_rfc3339();
        let record = WorkUnitRepositoryIntegrationRepo::create(
            &*self.db,
            CreateWorkUnitRepositoryIntegration {
                id: new_uuid_v4(),
                work_unit_integration_id: parent.id.clone(),
                task_id: task.id.clone(),
                work_unit_id: unit.id.clone(),
                execution_id: execution_id.to_owned(),
                repository_set_revision: repository_revision,
                repo_id: item.repo_id.clone(),
                source_workspace_id: item.source_workspace.id.clone(),
                source_branch: item.source_workspace.branch.clone(),
                source_sha: item.source_sha.clone(),
                target_workspace_id: item.target_workspace.id.clone(),
                target_branch: item.target_workspace.branch.clone(),
                target_before_sha,
                started_at: now.clone(),
                created_at: now.clone(),
                updated_at: now,
            },
        )
        .await?;
        self.ensure_repository_integration_event(task, actor, source, &record)
            .await?;
        Ok(record)
    }

    async fn integrate_repository(
        &self,
        task: &Task,
        actor: &ActorRef,
        source: &CollaborationActorSource,
        item: &PreparedRepositoryIntegration,
        mut record: WorkUnitRepositoryIntegration,
    ) -> Result<RepositoryIntegrationResult> {
        if matches!(
            record.outcome,
            WorkUnitRepositoryIntegrationOutcome::Success
                | WorkUnitRepositoryIntegrationOutcome::Unchanged
        ) {
            return repository_integration_result(&record, item).await;
        }
        let target_path = Path::new(&item.target_workspace.worktree_path);
        if matches!(
            record.outcome,
            WorkUnitRepositoryIntegrationOutcome::Conflict
                | WorkUnitRepositoryIntegrationOutcome::Failed
                | WorkUnitRepositoryIntegrationOutcome::Rejected
        ) {
            // Only rows without a terminal result are retried. A repository
            // conflict remains durable while a later call continues with
            // other rows that were still pending.
            return repository_integration_result(&record, item).await;
        }
        if record.outcome == WorkUnitRepositoryIntegrationOutcome::Running {
            match classify_repository_integration_recovery(target_path, &record).await? {
                IntegrationRecovery::Materialized(after_sha) => {
                    let base_sha = item
                        .base_sha
                        .as_deref()
                        .unwrap_or(&record.target_before_sha);
                    let outcome = if git::get_diff(target_path, base_sha).await?.is_empty() {
                        WorkUnitRepositoryIntegrationOutcome::Unchanged
                    } else {
                        WorkUnitRepositoryIntegrationOutcome::Success
                    };
                    record = self
                        .record_repository_integration_outcome(
                            task,
                            actor,
                            source,
                            &record,
                            outcome,
                            Some(&after_sha),
                            None,
                        )
                        .await?;
                    return repository_integration_result(&record, item).await;
                }
                IntegrationRecovery::Mismatch(kind) => {
                    record = self
                        .record_repository_integration_outcome(
                            task,
                            actor,
                            source,
                            &record,
                            WorkUnitRepositoryIntegrationOutcome::Failed,
                            None,
                            Some(&serde_json::json!({ "kind": kind }).to_string()),
                        )
                        .await?;
                    return repository_integration_result(&record, item).await;
                }
                IntegrationRecovery::Retry => {}
            }
        }
        if !git::is_worktree_clean(target_path).await? {
            record = self
                .record_repository_integration_outcome(
                    task,
                    actor,
                    source,
                    &record,
                    WorkUnitRepositoryIntegrationOutcome::Failed,
                    None,
                    Some(r#"{"kind":"target_worktree_dirty"}"#),
                )
                .await?;
            return repository_integration_result(&record, item).await;
        }
        match git::merge(target_path, &record.source_sha).await {
            Ok(()) => {
                let after_sha = git::get_current_sha(target_path).await?;
                if git::is_worktree_clean(target_path).await? {
                    let base_sha = item
                        .base_sha
                        .as_deref()
                        .unwrap_or(&record.target_before_sha);
                    let outcome = if git::get_diff(target_path, base_sha).await?.is_empty() {
                        WorkUnitRepositoryIntegrationOutcome::Unchanged
                    } else {
                        WorkUnitRepositoryIntegrationOutcome::Success
                    };
                    record = self
                        .record_repository_integration_outcome(
                            task,
                            actor,
                            source,
                            &record,
                            outcome,
                            Some(&after_sha),
                            None,
                        )
                        .await?;
                } else {
                    record = self
                        .record_repository_integration_outcome(
                            task,
                            actor,
                            source,
                            &record,
                            WorkUnitRepositoryIntegrationOutcome::Failed,
                            None,
                            Some(r#"{"kind":"target_worktree_dirty_after_merge"}"#),
                        )
                        .await?;
                }
            }
            Err(git::GitError::MergeConflict { .. }) => {
                recover_interrupted_repository_merge(target_path, &record).await?;
                record = self
                    .record_repository_integration_outcome(
                        task,
                        actor,
                        source,
                        &record,
                        WorkUnitRepositoryIntegrationOutcome::Conflict,
                        None,
                        Some(r#"{"kind":"merge_conflict"}"#),
                    )
                    .await?;
            }
            Err(_) => {
                if git::get_merge_head(target_path).await?.is_some() {
                    recover_interrupted_repository_merge(target_path, &record).await?;
                }
                let head = git::get_current_sha(target_path).await?;
                let kind = if head != record.target_before_sha
                    || !git::is_worktree_clean(target_path).await?
                {
                    "target_head_mismatch"
                } else {
                    "git_failure"
                };
                record = self
                    .record_repository_integration_outcome(
                        task,
                        actor,
                        source,
                        &record,
                        WorkUnitRepositoryIntegrationOutcome::Failed,
                        None,
                        Some(&serde_json::json!({ "kind": kind }).to_string()),
                    )
                    .await?;
            }
        }
        repository_integration_result(&record, item).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_repository_integration_outcome(
        &self,
        task: &Task,
        actor: &ActorRef,
        source: &CollaborationActorSource,
        record: &WorkUnitRepositoryIntegration,
        outcome: WorkUnitRepositoryIntegrationOutcome,
        target_after_sha: Option<&str>,
        conflict_metadata_json: Option<&str>,
    ) -> Result<WorkUnitRepositoryIntegration> {
        let now = now_rfc3339();
        let updated = WorkUnitRepositoryIntegrationRepo::transition(
            &*self.db,
            &record.id,
            record.version,
            outcome,
            target_after_sha,
            conflict_metadata_json,
            (outcome != WorkUnitRepositoryIntegrationOutcome::Running).then_some(now.as_str()),
            &now,
        )
        .await?;
        self.ensure_repository_integration_event(task, actor, source, &updated)
            .await?;
        Ok(updated)
    }

    async fn ensure_repository_integration_event(
        &self,
        task: &Task,
        actor: &ActorRef,
        source: &CollaborationActorSource,
        record: &WorkUnitRepositoryIntegration,
    ) -> Result<()> {
        let dedupe_key = format!(
            "work-unit-repository-integration:{}:{}:{}",
            record.id, record.version, record.outcome
        );
        if self
            .domain_events
            .get_by_dedupe(&dedupe_key)
            .await?
            .is_some()
        {
            return Ok(());
        }
        let now = record.updated_at.as_str();
        let mut event = self.event(
            "work_unit.repository_integration_changed",
            "work_unit_repository_integration",
            &record.id,
            task,
            actor,
            serde_json::json!({
                "task_id": record.task_id,
                "work_unit_id": record.work_unit_id,
                "repo_id": record.repo_id,
                "repository_revision": record.repository_set_revision,
                "parent_integration_id": record.work_unit_integration_id,
                "integration_id": record.id,
                "outcome": record.outcome.to_string(),
                "version": record.version
            }),
            now,
            source,
        );
        event.dedupe_key = Some(dedupe_key);
        self.domain_events.append(event).await?;
        Ok(())
    }

    async fn repository_integration_results(
        &self,
        parent_id: &str,
        work_unit_id: &str,
        prepared: &[PreparedRepositoryIntegration],
    ) -> Result<Vec<RepositoryIntegrationResult>> {
        let mut results = Vec::new();
        for item in prepared {
            let Some(record) = WorkUnitRepositoryIntegrationRepo::get_by_parent_and_repo(
                &*self.db,
                parent_id,
                &item.repo_id,
            )
            .await?
            else {
                continue;
            };
            if record.work_unit_id != work_unit_id {
                return Err(db::DbError::IdempotencyConflict.into());
            }
            results.push(repository_integration_result(&record, item).await?);
        }
        Ok(results)
    }

    async fn enqueue_after_integration_checks(
        &self,
        task: &Task,
        items: &[RepositoryIntegrationResult],
    ) {
        for item in items.iter().filter(|item| item.outcome == "success") {
            if let Err(error) = crate::validation_post_integration::enqueue_after_integration(
                &self.db,
                &self.event_bus,
                &task.id,
                &item.repo_id,
            )
            .await
            {
                tracing::warn!(task_id = %task.id, repo_id = %item.repo_id, %error, "after-integration validation enqueue failed");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_integration_outcome(
        &self,
        record: &WorkUnitIntegration,
        task: &Task,
        actor: &ActorRef,
        source: &CollaborationActorSource,
        work_unit_id: &str,
        outcome: WorkUnitIntegrationOutcome,
        target_after_sha: Option<String>,
        conflict_metadata_json: Option<String>,
    ) -> Result<WorkUnitIntegration> {
        let now = now_rfc3339();
        let event_type = match outcome {
            WorkUnitIntegrationOutcome::Success => "work_unit.integration_succeeded",
            WorkUnitIntegrationOutcome::Conflict => "work_unit.integration_conflicted",
            _ => "work_unit.integration_failed",
        };
        let event = self.event(
            event_type,
            "work_unit_integration",
            &record.id,
            task,
            actor,
            serde_json::json!({
                "task_id": task.id,
                "work_unit_id": work_unit_id,
                "integration_id": record.id,
                "outcome": outcome.to_string()
            }),
            &now,
            source,
        );
        let write = WorkUnitRepo::record_integration(
            &*self.db,
            RecordWorkUnitIntegration {
                id: record.id.clone(),
                expected_version: record.version,
                outcome,
                target_after_sha,
                conflict_metadata_json,
                finished_at: now.clone(),
                updated_at: now,
            },
            event,
        )
        .await?;
        self.domain_events.publish_committed(&write.event);
        Ok(write.record)
    }

    async fn authorize_work_unit(
        &self,
        source: &CollaborationActorSource,
        id: &str,
    ) -> Result<(Task, ActorRef)> {
        let task_id = WorkUnitRepo::get_task_id(&*self.db, id)
            .await?
            .ok_or_else(|| not_found("work_unit", id))?;
        self.collaboration
            .authorize_mutation_source(&task_id, source)
            .await
            .map_err(|error| match error {
                ServiceError::AuthorizationDenied { .. } => error,
                _ => not_found("work_unit", id),
            })
    }

    async fn ensure_work_unit_in_task(&self, task: &Task, id: &str) -> Result<WorkUnit> {
        let owner_task = WorkUnitRepo::get_task_id(&*self.db, id)
            .await?
            .ok_or_else(|| not_found("work_unit", id))?;
        if owner_task != task.id {
            return Err(not_found("work_unit", id));
        }
        WorkUnitRepo::get_by_id(&*self.db, id)
            .await?
            .ok_or_else(|| not_found("work_unit", id))
    }

    async fn ensure_dependencies_not_pinned(&self, id: &str) -> Result<()> {
        if !WorkUnitWorkspaceRepo::list_by_work_unit_id(&*self.db, id)
            .await?
            .is_empty()
        {
            return Err(ServiceError::conflict(
                "WorkUnit dependencies are fixed after its repository Workspace is prepared",
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn event(
        &self,
        event_type: &str,
        entity_type: &str,
        entity_id: &str,
        task: &Task,
        actor: &ActorRef,
        payload: serde_json::Value,
        now: &str,
        source: &CollaborationActorSource,
    ) -> CreateDomainEvent {
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: event_type.to_owned(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.to_owned(),
            actor_type: actor.kind().to_string(),
            actor_id: Some(actor.id().to_owned()),
            scope_type: "task".to_owned(),
            scope_id: task.id.clone(),
            correlation_id: match source {
                CollaborationActorSource::ProjectCopilot(run_id) => run_id.clone(),
                CollaborationActorSource::Human(_) | CollaborationActorSource::Execution(_) => {
                    new_uuid_v4()
                }
            },
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: payload.to_string(),
            created_at: now.to_owned(),
        }
    }
}

fn order_work_unit_integration_repositories(
    repository_set: &[db::TaskRepositorySetRevisionRepo],
    selected_repo_ids: &[String],
) -> Result<Vec<db::TaskRepositorySetRevisionRepo>> {
    let selected = selected_repo_ids
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let writable = repository_set
        .iter()
        .filter(|repository| {
            matches!(
                repository.role,
                TaskRepositoryRole::Primary | TaskRepositoryRole::Affected
            )
        })
        .filter(|repository| {
            selected_repo_ids.is_empty() || selected.contains(repository.repo_id.as_str())
        })
        .cloned()
        .collect::<Vec<_>>();
    if !selected_repo_ids.is_empty() && writable.len() != selected_repo_ids.len() {
        return Err(ServiceError::WorkUnitRepositoriesInvalid);
    }
    let mut ordered = writable;
    ordered.sort_by(|left, right| {
        let role_order = |role| match role {
            TaskRepositoryRole::Primary => 0,
            TaskRepositoryRole::Affected => 1,
            TaskRepositoryRole::Context => 2,
        };
        (role_order(left.role), left.position, left.repo_id.as_str()).cmp(&(
            role_order(right.role),
            right.position,
            right.repo_id.as_str(),
        ))
    });
    Ok(ordered)
}

fn validate_repository_integration_replay(
    existing: &WorkUnitRepositoryIntegration,
    parent: &WorkUnitIntegration,
    unit: &WorkUnit,
    execution_id: &str,
    repository_revision: i64,
    item: &PreparedRepositoryIntegration,
) -> Result<()> {
    if existing.work_unit_integration_id != parent.id
        || existing.task_id != unit.task_id
        || existing.work_unit_id != unit.id
        || existing.execution_id != execution_id
        || existing.repository_set_revision != repository_revision
        || existing.repo_id != item.repo_id
        || existing.source_workspace_id != item.source_workspace.id
        || existing.source_sha != item.source_sha
        || existing.target_workspace_id != item.target_workspace.id
    {
        return Err(db::DbError::IdempotencyConflict.into());
    }
    Ok(())
}

async fn classify_repository_integration_recovery(
    target_path: &Path,
    record: &WorkUnitRepositoryIntegration,
) -> Result<IntegrationRecovery> {
    if let Some(merge_head) = git::get_merge_head(target_path).await? {
        if merge_head != record.source_sha {
            return Ok(IntegrationRecovery::Mismatch(
                "interrupted_merge_source_mismatch",
            ));
        }
        if git::get_current_sha(target_path).await? != record.target_before_sha {
            return Ok(IntegrationRecovery::Mismatch("target_head_mismatch"));
        }
        recover_interrupted_repository_merge(target_path, record).await?;
        return Ok(IntegrationRecovery::Retry);
    }

    let head = git::get_current_sha(target_path).await?;
    if head == record.target_before_sha {
        return Ok(IntegrationRecovery::Retry);
    }
    if !git::is_worktree_clean(target_path).await? {
        return Ok(IntegrationRecovery::Mismatch("target_head_mismatch"));
    }
    if head == record.source_sha
        && git::is_ancestor(target_path, &record.target_before_sha, &record.source_sha).await?
    {
        return Ok(IntegrationRecovery::Materialized(head));
    }
    let parents = git::commit_parents(target_path, &head).await?;
    if parents.len() == 2
        && parents[0] == record.target_before_sha
        && parents[1] == record.source_sha
    {
        return Ok(IntegrationRecovery::Materialized(head));
    }
    Ok(IntegrationRecovery::Mismatch("target_head_mismatch"))
}

async fn recover_interrupted_repository_merge(
    target_path: &Path,
    record: &WorkUnitRepositoryIntegration,
) -> Result<()> {
    if git::get_merge_head(target_path).await?.as_deref() != Some(&record.source_sha) {
        return Err(invalid(
            "interrupted repository integration does not match its pinned source",
        ));
    }
    if git::get_current_sha(target_path).await? != record.target_before_sha {
        return Err(invalid(
            "interrupted repository integration target HEAD changed; recovery is required",
        ));
    }
    git::abort_merge(target_path).await.map_err(|error| {
        invalid(format!(
            "interrupted repository integration could not be aborted safely: {error}"
        ))
    })?;
    if git::get_current_sha(target_path).await? != record.target_before_sha
        || !git::is_worktree_clean(target_path).await?
    {
        return Err(invalid(
            "interrupted repository integration did not restore its pinned clean target",
        ));
    }
    Ok(())
}

async fn repository_integration_result(
    record: &WorkUnitRepositoryIntegration,
    item: &PreparedRepositoryIntegration,
) -> Result<RepositoryIntegrationResult> {
    let outcome = match record.outcome {
        WorkUnitRepositoryIntegrationOutcome::Running => "pending",
        WorkUnitRepositoryIntegrationOutcome::Success => {
            let base_sha = item
                .base_sha
                .as_deref()
                .unwrap_or(&record.target_before_sha);
            if git::get_diff(Path::new(&item.target_workspace.worktree_path), base_sha)
                .await?
                .is_empty()
            {
                "unchanged"
            } else {
                "success"
            }
        }
        WorkUnitRepositoryIntegrationOutcome::Unchanged => "unchanged",
        WorkUnitRepositoryIntegrationOutcome::Conflict => "conflict",
        WorkUnitRepositoryIntegrationOutcome::Failed
        | WorkUnitRepositoryIntegrationOutcome::Rejected => "failed",
    };
    Ok(RepositoryIntegrationResult {
        repo_id: record.repo_id.clone(),
        integration_id: record.id.clone(),
        source_sha: record.source_sha.clone(),
        before_sha: Some(record.target_before_sha.clone()),
        after_sha: record.target_after_sha.clone(),
        outcome: outcome.to_owned(),
    })
}

fn legacy_parent_repository_result(
    parent: &WorkUnitIntegration,
    repo_id: &str,
    outcome: &str,
) -> RepositoryIntegrationResult {
    RepositoryIntegrationResult {
        repo_id: repo_id.to_owned(),
        integration_id: parent.id.clone(),
        source_sha: parent.source_sha.clone(),
        before_sha: Some(parent.target_before_sha.clone()),
        after_sha: parent.target_after_sha.clone(),
        outcome: outcome.to_owned(),
    }
}

fn integration_failure_should_stop_batch(outcome: &str, terminal_before_retry: bool) -> bool {
    matches!(outcome, "conflict" | "failed") && !terminal_before_retry
}

async fn validate_work_unit_repository_ids(
    db: &SqliteDb,
    task_id: &str,
    repository_ids: &[String],
) -> Result<()> {
    let mut selected = std::collections::HashSet::with_capacity(repository_ids.len());
    if repository_ids
        .iter()
        .any(|repo_id| !selected.insert(repo_id.as_str()))
    {
        return Err(ServiceError::WorkUnitRepositoriesInvalid);
    }
    if repository_ids.is_empty() {
        return Ok(());
    }
    let repository_set = TaskRepositorySetRepo::get_current(db, task_id)
        .await?
        .ok_or(ServiceError::WorkUnitRepositoriesInvalid)?;
    let writable: std::collections::HashSet<&str> = repository_set
        .repositories
        .iter()
        .filter(|repository| {
            matches!(
                repository.role,
                TaskRepositoryRole::Primary | TaskRepositoryRole::Affected
            )
        })
        .map(|repository| repository.repo_id.as_str())
        .collect();
    if repository_ids
        .iter()
        .any(|repo_id| !writable.contains(repo_id.as_str()))
    {
        return Err(ServiceError::WorkUnitRepositoriesInvalid);
    }
    Ok(())
}

fn work_unit_provenance_intent(provenance: Option<&WorkUnitProvenance>) -> serde_json::Value {
    match provenance {
        None => serde_json::Value::Null,
        Some(WorkUnitProvenance::Actor(actor)) => {
            serde_json::json!({"kind":"actor","actor":actor})
        }
        Some(WorkUnitProvenance::WorkUnit(id)) => {
            serde_json::json!({"kind":"work_unit","id":id})
        }
        Some(WorkUnitProvenance::Artifact(id)) => {
            serde_json::json!({"kind":"artifact","id":id})
        }
        Some(WorkUnitProvenance::External(id)) => {
            serde_json::json!({"kind":"external","id":id})
        }
        Some(WorkUnitProvenance::LegacyActor(id)) => {
            serde_json::json!({"kind":"legacy_actor","id":id})
        }
    }
}

enum IntegrationRecovery {
    Retry,
    Materialized(String),
    Mismatch(&'static str),
}

fn validate_integration_replay(
    existing: &WorkUnitIntegration,
    work_unit_id: &str,
    execution_id: &str,
    source_sha: &str,
    source_workspace_id: &str,
) -> Result<()> {
    if existing.work_unit_id != work_unit_id
        || existing.execution_id != execution_id
        || existing.source_sha != source_sha
        || existing.source_workspace_id != source_workspace_id
    {
        return Err(db::DbError::IdempotencyConflict.into());
    }
    Ok(())
}

fn not_found(entity: &'static str, id: impl Into<String>) -> ServiceError {
    ServiceError::NotFound {
        entity,
        id: id.into(),
    }
}

fn invalid(message: impl Into<String>) -> ServiceError {
    ServiceError::InvalidOperation {
        message: message.into(),
    }
}

fn auto_integration_parent_state(
    outcome: WorkUnitIntegrationOutcome,
) -> (db::WorkUnitAutoIntegrationState, Option<String>) {
    match outcome {
        WorkUnitIntegrationOutcome::Success => (db::WorkUnitAutoIntegrationState::Succeeded, None),
        WorkUnitIntegrationOutcome::Conflict => (
            db::WorkUnitAutoIntegrationState::Conflict,
            Some("WorkUnit integration conflicted".to_owned()),
        ),
        WorkUnitIntegrationOutcome::Failed | WorkUnitIntegrationOutcome::Rejected => (
            db::WorkUnitAutoIntegrationState::Failed,
            Some(format!("WorkUnit integration {outcome}")),
        ),
        WorkUnitIntegrationOutcome::Running => (
            db::WorkUnitAutoIntegrationState::Running,
            Some("WorkUnit integration is still running".to_owned()),
        ),
    }
}

fn automatic_integration_admission_race(error: &ServiceError) -> bool {
    matches!(
        error,
        ServiceError::Conflict(_)
            | ServiceError::Coordination { .. }
            | ServiceError::Db(
                db::DbError::VersionConflict
                    | db::DbError::IdempotencyConflict
                    | db::DbError::TaskVersionConflict { .. }
                    | db::DbError::ProjectWriteRequired
                    | db::DbError::TaskDispatchPaused
                    | db::DbError::TaskDispatchCancelled
                    | db::DbError::TaskIntegrationOperationBusy
                    | db::DbError::TaskWorkspaceAuthorityBusy
            )
    )
}

async fn write_workspace_group_instructions(
    group: &WorkspaceGroup,
    members: &[WorkspaceGroupMember],
) -> Result<()> {
    let root = Path::new(&group.root_path);
    if !root.is_dir() {
        return Err(invalid("WorkspaceGroup root is unavailable"));
    }
    let mut index = "# Forge workspace group\n\nEach repository is a sibling directory. "
        .to_owned()
        + "Only repositories marked writable may be changed. Read-only repositories "
        + "are pinned inputs and must remain unchanged.\n\n"
        + "Before editing a repository, read its own `AGENTS.md` and `CLAUDE.md` "
        + "when present. These group instructions are generated outside the repositories.\n\n"
        + "| Directory | Task repository role | Access | Base commit |\n"
        + "|---|---|---|---|\n";
    for member in members {
        let role = match member.role {
            db::TaskRepositoryRole::Primary => "primary",
            db::TaskRepositoryRole::Affected => "affected",
            db::TaskRepositoryRole::Context => "context",
        };
        let access = if member.read_only {
            "read-only"
        } else {
            "writable"
        };
        index.push_str(&format!(
            "| `{}` | {} | {} | `{}` |\n",
            member.repo.id, role, access, member.base_sha
        ));
    }
    let instructions = "# Forge workspace instructions\n\nThe current directory contains sibling repository worktrees. Read `FORGE_WORKSPACE.md` first.\n\nChange files only in repositories marked writable there. Treat read-only repositories as pinned inputs. Before editing a repository, read its own `AGENTS.md` and `CLAUDE.md` when present.\n";
    tokio::fs::write(root.join("FORGE_WORKSPACE.md"), index)
        .await
        .map_err(|error| invalid(format!("failed to write WorkspaceGroup index: {error}")))?;
    tokio::fs::write(root.join("AGENTS.md"), instructions)
        .await
        .map_err(|error| invalid(format!("failed to write WorkspaceGroup AGENTS.md: {error}")))?;
    tokio::fs::write(root.join("CLAUDE.md"), instructions)
        .await
        .map_err(|error| invalid(format!("failed to write WorkspaceGroup CLAUDE.md: {error}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::{
        create_sqlite_pool, run_migrations, ActorKind, CoordinationMode, CreateAgentIdentity,
        CreateAgentProfile, CreateDomainEvent, CreateProject, CreateRepo, CreateRoleMembership,
        CreateTask, CreateTaskRole, CreateWorkUnit, CreateWorkspace, DaemonRepo, DaemonStatus,
        ExecutionRepo, ExecutionStatus, ProjectRepo, RepoRepo, RoleMembershipRepo,
        RoleMembershipStatus, TaskRepo, TaskRoleRepo, UpdateDaemonReport, UpdateExecution,
        UpdateRoleMembership, UpsertDaemon, WorkMode, WorkUnitRepo, WorkUnitStatus,
        WorkUnitWorkspaceRepo, WorkspaceRepo, WorkspaceStatus,
    };
    use std::{path::Path, process::Stdio, time::Duration};
    use tempfile::TempDir;
    use tokio::process::Command;

    fn event(
        event_type: &str,
        entity_type: &str,
        entity_id: &str,
        task_id: &str,
        actor_id: &str,
    ) -> CreateDomainEvent {
        let now = now_rfc3339();
        CreateDomainEvent {
            id: new_uuid_v4(),
            event_type: event_type.to_owned(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.to_owned(),
            actor_type: "human".to_owned(),
            actor_id: Some(actor_id.to_owned()),
            scope_type: "task".to_owned(),
            scope_id: task_id.to_owned(),
            correlation_id: new_uuid_v4(),
            causation_id: None,
            causation_depth: 0,
            dedupe_key: None,
            payload_json: serde_json::json!({
                "task_id": task_id,
                "entity_id": entity_id
            })
            .to_string(),
            created_at: now,
        }
    }

    async fn running_repository_execution(
        db: &SqliteDb,
        task_id: &str,
        workspace_id: &str,
        agent_id: &str,
        before_sha: &str,
    ) -> db::CreateExecution {
        let now = now_rfc3339();
        let agent = db::AgentRepo::get_by_id(db, agent_id)
            .await
            .expect("WorkUnit Execution Agent loads")
            .expect("WorkUnit Execution Agent exists");
        let daemon_id = agent
            .daemon_id
            .as_deref()
            .expect("WorkUnit Execution Agent has an authorized daemon");
        let daemon = db::DaemonRepo::get_by_id(db, daemon_id)
            .await
            .expect("WorkUnit Execution daemon loads")
            .expect("WorkUnit Execution daemon exists");
        let executor_config_snapshot_json = serde_json::json!({
            "agent_id": agent.id,
            "profile_id": agent.profile_id,
            "executor_type": agent.executor_type,
            "resolved_daemon_id": daemon.id,
            "daemon_authority": db::daemon_authority_snapshot(&agent, &daemon),
            "config": {}
        })
        .to_string();
        db::CreateExecution {
            id: new_uuid_v4(),
            task_id: task_id.to_owned(),
            agent_id: Some(agent_id.to_owned()),
            actor_ref: Some(ActorRef::Agent(agent_id.to_owned())),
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
            before_sha: Some(before_sha.to_owned()),
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(executor_config_snapshot_json),
            workspace_id: Some(workspace_id.to_owned()),
            created_at: now.clone(),
            updated_at: now,
        }
    }

    async fn run_git(path: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(path)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {} failed\nstdout: {}\nstderr: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    async fn integrate_parent(
        service: &WorkUnitService,
        db: &SqliteDb,
        source: CollaborationActorSource,
        work_unit_id: &str,
        execution_id: &str,
        idempotency_key: &str,
    ) -> WorkUnitIntegration {
        let batch = service
            .integrate(source, work_unit_id, execution_id, idempotency_key)
            .await
            .expect("WorkUnit integration batch");
        assert_eq!(batch.work_unit_id, work_unit_id);
        assert_eq!(batch.items.len(), 1, "single-repository Task result");
        let task_id = WorkUnitRepo::get_task_id(db, work_unit_id)
            .await
            .expect("WorkUnit Task lookup")
            .expect("WorkUnit Task exists");
        WorkUnitRepo::get_integration_by_idempotency(db, &task_id, idempotency_key)
            .await
            .expect("parent integration lookup")
            .expect("parent integration exists")
    }

    #[test]
    fn multirepo_integration_primary_first_then_affected_position() {
        let revision = |repo_id: &str, role, position| db::TaskRepositorySetRevisionRepo {
            task_id: "task".to_owned(),
            revision: 7,
            repo_id: repo_id.to_owned(),
            role,
            position,
        };
        let repositories = vec![
            revision("affected-late", TaskRepositoryRole::Affected, 4),
            revision("context", TaskRepositoryRole::Context, 0),
            revision("affected-first", TaskRepositoryRole::Affected, 1),
            revision("primary", TaskRepositoryRole::Primary, 9),
        ];
        let ordered = order_work_unit_integration_repositories(&repositories, &[])
            .expect("writable repositories order");
        assert_eq!(
            ordered
                .iter()
                .map(|repository| repository.repo_id.as_str())
                .collect::<Vec<_>>(),
            ["primary", "affected-first", "affected-late"]
        );
        assert!(
            order_work_unit_integration_repositories(&repositories, &["context".to_owned()])
                .is_err()
        );
    }

    #[test]
    fn multirepo_integration_conflict_preserves_success_and_retries_pending_only() {
        fn attempted_repositories<'a>(rows: &[(&'a str, &'a str, bool)]) -> Vec<&'a str> {
            let mut attempted = Vec::new();
            for &(repo_id, outcome, terminal_before_retry) in rows {
                attempted.push(repo_id);
                if integration_failure_should_stop_batch(outcome, terminal_before_retry) {
                    break;
                }
            }
            attempted
        }

        let successful = RepositoryIntegrationResult {
            repo_id: "primary".to_owned(),
            integration_id: "primary-integration".to_owned(),
            source_sha: "a".repeat(40),
            before_sha: Some("b".repeat(40)),
            after_sha: Some("c".repeat(40)),
            outcome: "success".to_owned(),
        };
        let conflict = RepositoryIntegrationResult {
            repo_id: "affected-first".to_owned(),
            integration_id: "conflicted-integration".to_owned(),
            source_sha: "d".repeat(40),
            before_sha: Some("e".repeat(40)),
            after_sha: None,
            outcome: "conflict".to_owned(),
        };
        let first_attempt = attempted_repositories(&[
            ("primary", "success", false),
            ("affected-first", "conflict", false),
            ("affected-later", "pending", false),
        ]);
        assert_eq!(first_attempt, ["primary", "affected-first"]);

        // The first replay returns the durable success and conflict without
        // changing either row, then reaches the still-pending repository.
        let retry_attempt = attempted_repositories(&[
            ("primary", "success", true),
            ("affected-first", "conflict", true),
            ("affected-later", "pending", false),
        ]);
        assert_eq!(
            retry_attempt,
            ["primary", "affected-first", "affected-later"]
        );
        assert_eq!(successful.outcome, "success");
        let success_sha = "c".repeat(40);
        assert_eq!(successful.after_sha.as_deref(), Some(success_sha.as_str()));
        assert_eq!(conflict.outcome, "conflict");
        assert_eq!(conflict.after_sha, None);
    }

    #[tokio::test]
    async fn guided_workspace_preparation_requires_current_authority_and_exact_quality_scope() {
        let temp = TempDir::new().expect("temporary directory");
        let database_path = temp.path().join("pr5-integration.db");
        let database_url = format!("sqlite://{}", database_path.display());
        let pool = create_sqlite_pool(&database_url).await.expect("pool");
        run_migrations(&pool).await.expect("migrations");
        let db = Arc::new(SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(16));
        let repository_path = temp.path().join("repository");
        std::fs::create_dir_all(&repository_path).expect("repository directory");
        git::init(&repository_path).await.expect("git init");
        run_git(&repository_path, &["checkout", "-B", "main"]).await;
        std::fs::write(repository_path.join("base.txt"), "base\n").expect("base file");
        let base_sha = git::commit_all(&repository_path, "initial")
            .await
            .expect("base commit");

        let now = now_rfc3339();
        let project_id = new_uuid_v4();
        let task_id = new_uuid_v4();
        let repo_id = new_uuid_v4();
        let human_id = new_uuid_v4();
        let agent_id = new_uuid_v4();
        let task_role_id = new_uuid_v4();
        db::UserRepo::create_user(
            &*db,
            &db::User {
                id: human_id.clone(),
                email: "pr5-integration@example.invalid".to_owned(),
                password_hash: "unused".to_owned(),
                display_name: None,
                is_admin: false,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Human");
        ProjectRepo::create(
            &*db,
            CreateProject {
                id: project_id.clone(),
                name: "PR5 integration".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: Some(human_id.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Project");
        let daemon_id = new_uuid_v4();
        DaemonRepo::upsert_by_machine_id(
            &*db,
            UpsertDaemon {
                id: daemon_id.clone(),
                machine_id: format!("pr5-integration-machine-{daemon_id}"),
                hostname: "pr5-integration-daemon".to_owned(),
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                agent_version: Some("fixture".to_owned()),
                labels_json: "{}".to_owned(),
                status: DaemonStatus::Online,
                registration_token_hash: Some(format!("pr5-integration-token-{daemon_id}")),
                owner_id: Some(human_id.clone()),
                visibility: "account".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("authorized external daemon creates");
        DaemonRepo::update_report(
            &*db,
            UpdateDaemonReport {
                id: daemon_id.clone(),
                last_report_at: now.clone(),
                status: DaemonStatus::Online,
                detected_clis_json: r#"[{"kind":"codex","availability":"authenticated"}]"#
                    .to_owned(),
                labels_json: None,
                updated_at: now.clone(),
            },
        )
        .await
        .expect("external daemon reports authenticated codex CLI");
        db::AgentRepo::create_identity_with_profile(
            &*db,
            CreateAgentIdentity {
                id: agent_id.clone(),
                name: "WorkUnit worker".to_owned(),
                description: None,
                max_concurrent_tasks: 4,
                heartbeat_interval_seconds: 30,
                max_missed_heartbeats: 3,
                status: db::AgentStatus::Idle,
                last_heartbeat_at: None,
                is_default: false,
                paused: false,
                owner_id: Some(human_id.clone()),
                visibility: "account".to_owned(),
                account_permission_ceiling: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            CreateAgentProfile {
                id: new_uuid_v4(),
                identity_id: agent_id.clone(),
                backend_kind: "cli".to_owned(),
                executor_type: "codex".to_owned(),
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_policy: None,
                prompt_template: None,
                capabilities_json: "[]".to_owned(),
                tool_policy_json: "{}".to_owned(),
                config_json: "{}".to_owned(),
                credential_ref: None,
                daemon_id: Some(daemon_id),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Agent");
        RepoRepo::create(
            &*db,
            CreateRepo {
                id: repo_id.clone(),
                project_id: project_id.clone(),
                name: "repository".to_owned(),
                remote_url: repository_path.to_string_lossy().into_owned(),
                local_path: Some(repository_path.to_string_lossy().into_owned()),
                work_mode: WorkMode::DirectMerge,
                default_branch: "main".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Repo");
        TaskRepo::create(
            &*db,
            CreateTask {
                id: task_id.clone(),
                project_id: project_id.clone(),
                repo_id: Some(repo_id.clone()),
                parent_task_id: None,
                title: "Task".to_owned(),
                description: None,
                lifecycle_state: db::TaskLifecycleState::Ready,
                is_automation: false,
                priority: 0,
                repositories: Vec::new(),
                subtask_order: None,
                merge_config: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Task");
        let coordinator_role_id = new_uuid_v4();
        for (id, role, configuration) in [
            (
                &task_role_id,
                "implementer",
                r#"{"schema_version":1,"capabilities":[],"rework":null}"#,
            ),
            (
                &coordinator_role_id,
                "coordinator",
                r#"{"schema_version":1,"capabilities":["orchestration"],"rework":null}"#,
            ),
        ] {
            TaskRoleRepo::create_with_configuration(
                &*db,
                CreateTaskRole {
                    id: id.clone(),
                    task_id: task_id.clone(),
                    role: role.to_owned(),
                    coordination_mode: Some(CoordinationMode::Independent),
                    policy_json: "{}".to_owned(),
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
                configuration,
            )
            .await
            .expect("role");
            RoleMembershipRepo::add(
                &*db,
                CreateRoleMembership {
                    id: new_uuid_v4(),
                    task_role_id: id.clone(),
                    actor_kind: ActorKind::Agent,
                    actor_id: agent_id.clone(),
                    status: RoleMembershipStatus::Active,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
            )
            .await
            .expect("membership");
        }
        let source = CollaborationActorSource::Human(human_id.clone());
        let service = WorkUnitService::new(
            Arc::clone(&db),
            Arc::clone(&event_bus),
            temp.path().join("workspaces"),
            Arc::new(RepoCacheLockManager::new()),
            Arc::new(WorkspaceExecutionLockManager::new()),
        );
        let mut units = Vec::new();
        for title in ["Quality correction", "Unrelated manual scope"] {
            let unit = service
                .create(
                    source.clone(),
                    CreateWorkUnitInput {
                        task_id: task_id.clone(),
                        title: title.to_owned(),
                        scope: title.to_owned(),
                        execution_instructions: None,
                        role: "implementer".to_owned(),
                        parent_work_unit_id: None,
                        assigned_actor: Some(ActorRef::Agent(agent_id.clone())),
                        requires_integration: true,
                        provenance: None,
                        review_subject: None,
                        artifact_inputs: Vec::new(),
                        review_approval: None,
                    },
                )
                .await
                .expect("assigned repository WorkUnit");
            units.push(unit);
        }
        service
            .prepare_coordination_workspaces(&task_id, &human_id, 1)
            .await
            .expect("manual mode remains manual");
        assert!(
            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*db, &units[0].id)
                .await
                .expect("workspaces")
                .is_empty()
        );
        let task = TaskRepo::get_by_id(&*db, &task_id, false)
            .await
            .expect("task")
            .expect("row");
        let coordination =
            crate::TaskCoordinationService::new(Arc::clone(&db), Arc::clone(&event_bus));
        coordination
            .authorize(
                &task_id,
                &human_id,
                crate::task_coordination::AuthorizationInput {
                    expected_task_version: task.version,
                    expected_coordination_version: 1,
                    mode: db::TaskCoordinationMode::Proposal,
                    coordinator_task_role_id: Some(coordinator_role_id),
                    coordinator_actor: Some(ActorRef::Agent(agent_id)),
                    envelope: None,
                    idempotency_key: "authorize-workspace-preparation".to_owned(),
                },
            )
            .await
            .expect("authorization");
        service
            .prepare_coordination_workspaces(&task_id, &human_id, 2)
            .await
            .expect("unlinked work remains manual");
        assert!(
            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*db, &units[0].id)
                .await
                .expect("workspaces")
                .is_empty()
        );
        let quality = coordination
            .create_quality_request(
                &task_id,
                &human_id,
                crate::task_coordination::QualityRequestInput {
                    source_artifact_id: None,
                    category: db::TaskQualityCategory::Specialist,
                    target_kind: db::TaskQualityTargetKind::Specialist,
                    target_task_role_id: Some(task_role_id),
                    target_actor: None,
                    summary: "Inspect a bounded quality correction".to_owned(),
                    findings: Vec::new(),
                    resolution_condition: "Exact result is inspected".to_owned(),
                    idempotency_key: "quality-preparation".to_owned(),
                },
            )
            .await
            .expect("quality request");
        db::TaskCoordinationRepo::update_task_quality_request_state(
            &*db,
            db::UpdateTaskQualityRequestState {
                id: quality.id,
                expected_version: quality.version,
                state: db::TaskQualityState::WorkCreated,
                handoff_id: None,
                work_unit_id: Some(Some(units[0].id.clone())),
                coordination_request_id: None,
                resolution_kind: None,
                resolution_ref: None,
                resolution_digest: None,
                requires_human_reason_code: None,
                requires_human_reason: None,
                updated_at: now.clone(),
                event: None,
            },
        )
        .await
        .expect("durable quality consumer links exact scope");
        for (stale, revoked, version) in [(1, false, 2), (0, true, 2), (0, false, 3)] {
            sqlx::query(
                "UPDATE task_coordination SET team_stale = ?, revoked_at = ? WHERE task_id = ?",
            )
            .bind(stale)
            .bind(if revoked { Some(now.as_str()) } else { None })
            .bind(&task_id)
            .execute(db.pool())
            .await
            .expect("authority change");
            service
                .prepare_coordination_workspaces(&task_id, &human_id, version)
                .await
                .expect("closed authority fence");
            assert!(
                WorkUnitWorkspaceRepo::list_by_work_unit_id(&*db, &units[0].id)
                    .await
                    .expect("workspaces")
                    .is_empty()
            );
        }
        let blockers = service
            .prepare_coordination_workspaces(&task_id, &human_id, 2)
            .await
            .expect("authorized preparation");
        assert!(blockers.is_empty(), "{blockers:?}");
        let workspace = WorkUnitWorkspaceRepo::list_by_work_unit_id(&*db, &units[0].id)
            .await
            .expect("workspaces")
            .into_iter()
            .next()
            .expect("prepared exact scope");
        assert_eq!(workspace.before_sha.as_deref(), Some(base_sha.as_str()));
        assert!(
            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*db, &units[1].id)
                .await
                .expect("workspaces")
                .is_empty()
        );
        service
            .prepare_coordination_workspaces(&task_id, &human_id, 2)
            .await
            .expect("idempotent preparation");
        assert_eq!(
            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*db, &units[0].id)
                .await
                .expect("workspaces")
                .into_iter()
                .next()
                .expect("row")
                .id,
            workspace.id
        );
    }

    #[tokio::test]
    async fn multirepo_integration_single_repo_preserves_0_9_1_workspace_and_response() {
        let temp = TempDir::new().expect("temporary directory");
        let database_path = temp.path().join("pr5-integration.db");
        let database_url = format!("sqlite://{}", database_path.display());
        let pool = create_sqlite_pool(&database_url).await.expect("pool");
        run_migrations(&pool).await.expect("migrations");
        let db = Arc::new(SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(16));
        let repository_path = temp.path().join("repository");
        std::fs::create_dir_all(&repository_path).expect("repository directory");
        git::init(&repository_path).await.expect("git init");
        run_git(&repository_path, &["checkout", "-B", "main"]).await;
        std::fs::write(repository_path.join("base.txt"), "base\n").expect("base file");
        let base_sha = git::commit_all(&repository_path, "initial")
            .await
            .expect("base commit");

        let now = now_rfc3339();
        let project_id = new_uuid_v4();
        let task_id = new_uuid_v4();
        let repo_id = new_uuid_v4();
        let human_id = new_uuid_v4();
        let agent_id = new_uuid_v4();
        let task_role_id = new_uuid_v4();
        db::UserRepo::create_user(
            &*db,
            &db::User {
                id: human_id.clone(),
                email: "pr5-integration@example.invalid".to_owned(),
                password_hash: "unused".to_owned(),
                display_name: None,
                is_admin: false,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Human");
        ProjectRepo::create(
            &*db,
            CreateProject {
                id: project_id.clone(),
                name: "PR5 integration".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: Some(human_id.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Project");
        let daemon_id = new_uuid_v4();
        DaemonRepo::upsert_by_machine_id(
            &*db,
            UpsertDaemon {
                id: daemon_id.clone(),
                machine_id: format!("pr5-integration-machine-{daemon_id}"),
                hostname: "pr5-integration-daemon".to_owned(),
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                agent_version: Some("fixture".to_owned()),
                labels_json: "{}".to_owned(),
                status: DaemonStatus::Online,
                registration_token_hash: Some(format!("pr5-integration-token-{daemon_id}")),
                owner_id: Some(human_id.clone()),
                visibility: "account".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("authorized external daemon creates");
        DaemonRepo::update_report(
            &*db,
            UpdateDaemonReport {
                id: daemon_id.clone(),
                last_report_at: now.clone(),
                status: DaemonStatus::Online,
                detected_clis_json: r#"[{"kind":"codex","availability":"authenticated"}]"#
                    .to_owned(),
                labels_json: None,
                updated_at: now.clone(),
            },
        )
        .await
        .expect("external daemon reports authenticated codex CLI");
        db::AgentRepo::create_identity_with_profile(
            &*db,
            CreateAgentIdentity {
                id: agent_id.clone(),
                name: "WorkUnit worker".to_owned(),
                description: None,
                max_concurrent_tasks: 4,
                heartbeat_interval_seconds: 30,
                max_missed_heartbeats: 3,
                status: db::AgentStatus::Idle,
                last_heartbeat_at: None,
                is_default: false,
                paused: false,
                owner_id: Some(human_id.clone()),
                visibility: "account".to_owned(),
                account_permission_ceiling: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            CreateAgentProfile {
                id: new_uuid_v4(),
                identity_id: agent_id.clone(),
                backend_kind: "cli".to_owned(),
                executor_type: "codex".to_owned(),
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_policy: None,
                prompt_template: None,
                capabilities_json: "[]".to_owned(),
                tool_policy_json: "{}".to_owned(),
                config_json: "{}".to_owned(),
                credential_ref: None,
                daemon_id: Some(daemon_id),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Agent");
        RepoRepo::create(
            &*db,
            CreateRepo {
                id: repo_id.clone(),
                project_id: project_id.clone(),
                name: "repository".to_owned(),
                remote_url: repository_path.to_string_lossy().into_owned(),
                local_path: Some(repository_path.to_string_lossy().into_owned()),
                work_mode: WorkMode::DirectMerge,
                default_branch: "main".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Repo");
        TaskRepo::create(
            &*db,
            CreateTask {
                id: task_id.clone(),
                project_id: project_id.clone(),
                repo_id: Some(repo_id.clone()),
                parent_task_id: None,
                title: "Task".to_owned(),
                description: None,
                lifecycle_state: db::TaskLifecycleState::Ready,
                is_automation: false,
                priority: 0,
                repositories: Vec::new(),
                subtask_order: None,
                merge_config: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Task");
        TaskRoleRepo::create(
            &*db,
            CreateTaskRole {
                id: task_role_id.clone(),
                task_id: task_id.clone(),
                role: "implementer".to_owned(),
                coordination_mode: Some(CoordinationMode::Independent),
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("TaskRole");
        RoleMembershipRepo::add(
            &*db,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id: task_role_id.clone(),
                actor_kind: ActorKind::Agent,
                actor_id: agent_id.clone(),
                status: RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("membership");
        RoleMembershipRepo::add(
            &*db,
            CreateRoleMembership {
                id: new_uuid_v4(),
                task_role_id: task_role_id.clone(),
                actor_kind: ActorKind::Human,
                actor_id: human_id.clone(),
                status: RoleMembershipStatus::Active,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Human TaskRole membership");

        let workspace_root = temp.path().join("workspaces");
        let manager = WorkspaceManager::new(workspace_root.clone());
        let integration_path = manager
            .create_worktree_named(
                &repository_path.to_string_lossy(),
                &task_id,
                "repository",
                "main",
            )
            .await
            .expect("Task integration worktree");
        let integration_workspace = WorkspaceRepo::create(
            &*db,
            CreateWorkspace {
                id: new_uuid_v4(),
                task_id: task_id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: integration_path.to_string_lossy().into_owned(),
                branch: workspace::task_branch_name(&task_id),
                status: WorkspaceStatus::Ready,
                before_sha: Some(base_sha.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Task integration Workspace");

        let repo_cache_locks = Arc::new(RepoCacheLockManager::default());
        let integration_locks = Arc::new(WorkspaceExecutionLockManager::default());
        let service = WorkUnitService::new(
            Arc::clone(&db),
            Arc::clone(&event_bus),
            workspace_root.clone(),
            Arc::clone(&repo_cache_locks),
            Arc::clone(&integration_locks),
        );
        let human_repo_unit = service
            .create(
                CollaborationActorSource::Human(human_id.clone()),
                CreateWorkUnitInput {
                    task_id: task_id.clone(),
                    title: "Human repository allocation".to_owned(),
                    scope: "requires a repository execution".to_owned(),
                    execution_instructions: None,
                    role: "implementer".to_owned(),
                    parent_work_unit_id: None,
                    assigned_actor: Some(ActorRef::Human(human_id.clone())),
                    requires_integration: true,
                    provenance: None,
                    review_subject: None,
                    artifact_inputs: Vec::new(),
                    review_approval: None,
                },
            )
            .await
            .expect("Human may hold an eligible coordination allocation");
        let human_repo_readiness = service
            .readiness(
                CollaborationActorSource::Human(human_id.clone()),
                &human_repo_unit.id,
            )
            .await
            .expect("repository allocation readiness");
        assert!(!human_repo_readiness.runnable);
        assert!(human_repo_readiness.ready_for_allocation);
        let mut committed_notifications = event_bus.subscribe();

        #[allow(clippy::too_many_arguments)]
        async fn add_result(
            db: &SqliteDb,
            manager: &WorkspaceManager,
            repository_path: &Path,
            task_id: &str,
            repo_id: &str,
            human_id: &str,
            agent_id: &str,
            unit_title: &str,
            file_name: &str,
            contents: &str,
            base_sha: &str,
        ) -> (db::WorkUnit, db::Workspace, String, String) {
            let now = now_rfc3339();
            let unit_id = new_uuid_v4();
            let unit = WorkUnitRepo::create(
                db,
                CreateWorkUnit {
                    id: unit_id.clone(),
                    task_id: task_id.to_owned(),
                    parent_work_unit_id: None,
                    title: unit_title.to_owned(),
                    scope: "test scope".to_owned(),
                    execution_instructions: None,
                    role: "implementer".to_owned(),
                    assigned_actor: Some(ActorRef::Agent(agent_id.to_owned())),
                    requires_integration: true,
                    provenance: None,
                    artifact_input_ids: Vec::new(),
                    repository_ids: Vec::new(),
                    review_approval_gate_id: None,
                    review_approval_line_id: None,
                    created_by: ActorRef::Human(human_id.to_owned()),
                    created_at: now.clone(),
                },
                event(
                    "work_unit.created",
                    "work_unit",
                    &unit_id,
                    task_id,
                    human_id,
                ),
            )
            .await
            .expect("WorkUnit")
            .record;
            let workspace_id = new_uuid_v4();
            let workspace_group_id = new_uuid_v4();
            let group_root = manager
                .work_unit_group_path(task_id, &unit_id, &workspace_group_id)
                .expect("WorkUnit WorkspaceGroup root");
            tokio::fs::create_dir_all(&group_root)
                .await
                .expect("WorkUnit WorkspaceGroup root creates");
            WorkspaceRepo::create_group_for_work_unit(
                db,
                db::CreateWorkspaceGroup {
                    id: workspace_group_id.clone(),
                    task_id: task_id.to_owned(),
                    work_unit_id: unit_id.clone(),
                    root_path: group_root.to_string_lossy().into_owned(),
                    created_at: now.clone(),
                },
            )
            .await
            .expect("WorkUnit WorkspaceGroup");
            let (path, branch) = manager
                .create_group_worktree(
                    &repository_path.to_string_lossy(),
                    workspace::GroupWorktreeIdentity {
                        task_id,
                        work_unit_id: &unit_id,
                        group_id: &workspace_group_id,
                        workspace_id: &workspace_id,
                        repo_id,
                    },
                    base_sha,
                    false,
                )
                .await
                .expect("WorkUnit group worktree");
            let workspace = WorkUnitWorkspaceRepo::create_for_work_unit(
                db,
                db::CreateWorkUnitWorkspace {
                    workspace: CreateWorkspace {
                        id: workspace_id.clone(),
                        task_id: task_id.to_owned(),
                        repo_id: repo_id.to_owned(),
                        worktree_path: path.to_string_lossy().into_owned(),
                        branch,
                        status: WorkspaceStatus::Ready,
                        before_sha: Some(base_sha.to_owned()),
                        created_at: now.clone(),
                        updated_at: now.clone(),
                    },
                    work_unit_id: unit_id.clone(),
                    workspace_group_id,
                },
            )
            .await
            .expect("WorkUnit Workspace");
            std::fs::write(path.join(file_name), contents).expect("WorkUnit file");
            let source_sha = git::commit_all(&path, "WorkUnit result")
                .await
                .expect("WorkUnit result commit");
            let execution_id = new_uuid_v4();
            sqlx::query(
                "INSERT INTO execution (
                     id, task_id, agent_id, role, status, workspace_id, before_sha,
                     created_at, updated_at, actor_kind, actor_id,
                     work_unit_id, work_unit_version
                 ) VALUES (?, ?, ?, 'implementer', 'running', ?, ?, ?, ?, 'agent', ?, ?, 1)",
            )
            .bind(&execution_id)
            .bind(task_id)
            .bind(agent_id)
            .bind(&workspace_id)
            .bind(base_sha)
            .bind(&now)
            .bind(&now)
            .bind(agent_id)
            .bind(&unit_id)
            .execute(db.pool())
            .await
            .expect("WorkUnit Execution admission");
            ExecutionRepo::update(
                db,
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
                    after_sha: Some(Some(source_sha.clone())),
                    error: None,
                    executor_config_snapshot_json: None,
                    updated_at: now.clone(),
                },
            )
            .await
            .expect("Execution completion");
            WorkUnitRepo::transition(
                db,
                db::TransitionWorkUnit {
                    id: unit_id.clone(),
                    expected_version: 1,
                    status: WorkUnitStatus::Completed,
                    updated_at: now,
                    reviewed_result: None,
                },
                event(
                    "work_unit.completed",
                    "work_unit",
                    &unit_id,
                    task_id,
                    human_id,
                ),
            )
            .await
            .expect("WorkUnit completion");
            (unit, workspace, execution_id, source_sha)
        }

        #[allow(clippy::too_many_arguments)]
        async fn begin_running_integration(
            db: &SqliteDb,
            task_id: &str,
            work_unit: &db::WorkUnit,
            workspace: &db::Workspace,
            execution_id: &str,
            source_sha: &str,
            target: &db::Workspace,
            target_before_sha: &str,
            idempotency_key: &str,
            human_id: &str,
        ) -> db::WorkUnitIntegration {
            let integration_id = new_uuid_v4();
            let now = now_rfc3339();
            WorkUnitRepo::begin_integration(
                db,
                CreateWorkUnitIntegration {
                    id: integration_id.clone(),
                    task_id: task_id.to_owned(),
                    work_unit_id: work_unit.id.clone(),
                    execution_id: execution_id.to_owned(),
                    source_workspace_id: workspace.id.clone(),
                    source_branch: workspace.branch.clone(),
                    source_sha: source_sha.to_owned(),
                    target_workspace_id: target.id.clone(),
                    target_branch: target.branch.clone(),
                    target_before_sha: target_before_sha.to_owned(),
                    operation_idempotency_key: idempotency_key.to_owned(),
                    started_at: now.clone(),
                    created_at: now,
                },
                event(
                    "work_unit.integration_started",
                    "work_unit_integration",
                    &integration_id,
                    task_id,
                    human_id,
                ),
            )
            .await
            .expect("persist running integration before Git")
            .record
        }

        let (first_unit, first_workspace, first_execution, first_sha) = add_result(
            &db,
            &manager,
            &repository_path,
            &task_id,
            &repo_id,
            &human_id,
            &agent_id,
            "clean integration",
            "result.txt",
            "first result\n",
            &base_sha,
        )
        .await;
        assert_eq!(
            git::get_current_sha(&integration_path).await.unwrap(),
            base_sha
        );
        let dependent_id = new_uuid_v4();
        WorkUnitRepo::create(
            &*db,
            CreateWorkUnit {
                id: dependent_id.clone(),
                task_id: task_id.clone(),
                parent_work_unit_id: None,
                title: "dependent WorkUnit".to_owned(),
                scope: "wait for integrated prerequisite".to_owned(),
                execution_instructions: None,
                role: "implementer".to_owned(),
                assigned_actor: Some(ActorRef::Agent(agent_id.clone())),
                requires_integration: false,
                provenance: None,
                artifact_input_ids: Vec::new(),
                repository_ids: Vec::new(),
                review_approval_gate_id: None,
                review_approval_line_id: None,
                created_by: ActorRef::Human(human_id.clone()),
                created_at: now_rfc3339(),
            },
            event(
                "work_unit.created",
                "work_unit",
                &dependent_id,
                &task_id,
                &human_id,
            ),
        )
        .await
        .expect("dependent WorkUnit creates");
        WorkUnitRepo::add_dependency(
            &*db,
            db::AddWorkUnitDependency {
                work_unit_id: dependent_id.clone(),
                depends_on_work_unit_id: first_unit.id.clone(),
                expected_version: 1,
                created_by: ActorRef::Human(human_id.clone()),
                created_at: now_rfc3339(),
            },
            event(
                "work_unit.dependency_added",
                "work_unit",
                &dependent_id,
                &task_id,
                &human_id,
            ),
        )
        .await
        .expect("dependent WorkUnit records its prerequisite");
        let blocked_readiness = service
            .readiness(
                CollaborationActorSource::Human(human_id.clone()),
                &dependent_id,
            )
            .await
            .expect("prerequisite is not yet integrated");
        assert!(!blocked_readiness.runnable);
        assert_eq!(
            blocked_readiness.unsatisfied_dependency_ids,
            vec![first_unit.id.clone()]
        );
        let first_batch = service
            .integrate(
                CollaborationActorSource::Human(human_id.clone()),
                &first_unit.id,
                &first_execution,
                "integrate-first-result",
            )
            .await
            .expect("single-repository WorkUnit integration response");
        assert_eq!(first_batch.task_id, task_id);
        assert_eq!(first_batch.work_unit_id, first_unit.id);
        assert_eq!(first_batch.repository_revision, 1);
        assert_eq!(first_batch.items.len(), 1);
        assert_eq!(first_batch.items[0].repo_id, repo_id);
        assert_eq!(first_batch.items[0].outcome, "success");
        let first =
            WorkUnitRepo::get_integration_by_idempotency(&*db, &task_id, "integrate-first-result")
                .await
                .expect("parent integration lookup")
                .expect("parent integration exists");
        assert_ne!(first_batch.items[0].integration_id, first.id);
        assert_eq!(first.outcome, WorkUnitIntegrationOutcome::Success);
        assert_eq!(first.source_sha, first_sha);
        assert_eq!(first.source_workspace_id, first_workspace.id);
        assert_eq!(first.target_workspace_id, integration_workspace.id);
        assert_eq!(first.target_before_sha, base_sha);
        let durable_notification_ids = sqlx::query_scalar::<_, String>(
            "SELECT id FROM domain_event
             WHERE entity_type = 'work_unit_integration' AND entity_id = ?
               AND event_type IN ('work_unit.integration_started', 'work_unit.integration_succeeded')
             ORDER BY sequence",
        )
        .bind(&first.id)
        .fetch_all(db.pool())
        .await
        .expect("durable integration events");
        assert_eq!(durable_notification_ids.len(), 2);
        let mut observed_parent_event_ids = std::collections::HashSet::new();
        for _ in 0..4 {
            let notification = committed_notifications
                .recv()
                .await
                .expect("integration notification");
            observed_parent_event_ids.insert(notification.entity_id);
            if durable_notification_ids
                .iter()
                .all(|event_id| observed_parent_event_ids.contains(event_id))
            {
                break;
            }
        }
        assert!(durable_notification_ids
            .iter()
            .all(|event_id| observed_parent_event_ids.contains(event_id)));
        let ready_after_integration = service
            .readiness(
                CollaborationActorSource::Human(human_id.clone()),
                &dependent_id,
            )
            .await
            .expect("integrated prerequisite releases dependent");
        assert!(ready_after_integration.runnable);
        assert!(ready_after_integration
            .unsatisfied_dependency_ids
            .is_empty());
        let after_first = git::get_current_sha(&integration_path)
            .await
            .expect("integrated head");
        assert_eq!(
            first.target_after_sha.as_deref(),
            Some(after_first.as_str())
        );
        let replay = integrate_parent(
            &service,
            &db,
            CollaborationActorSource::Human(human_id.clone()),
            &first_unit.id,
            &first_execution,
            "integrate-first-result",
        )
        .await;
        assert_eq!(replay.id, first.id);
        assert_eq!(
            git::get_current_sha(&integration_path).await.unwrap(),
            after_first
        );
        assert!(integration_path.join("result.txt").exists());

        let (second_unit, second_workspace, second_execution, second_sha) = add_result(
            &db,
            &manager,
            &repository_path,
            &task_id,
            &repo_id,
            &human_id,
            &agent_id,
            "conflicting integration",
            "conflict.txt",
            "WorkUnit version\n",
            &after_first,
        )
        .await;
        std::fs::write(
            integration_path.join("conflict.txt"),
            "Task target version\n",
        )
        .expect("target conflict");
        git::commit_all(&integration_path, "Task integration change")
            .await
            .expect("target commit");
        let before_conflict = git::get_current_sha(&integration_path)
            .await
            .expect("conflict target head");
        let conflict_idempotency_key = "integrate-conflicting-result";
        let interrupted_attempt_id = new_uuid_v4();
        let interrupted_at = now_rfc3339();
        WorkUnitRepo::begin_integration(
            &*db,
            db::CreateWorkUnitIntegration {
                id: interrupted_attempt_id.clone(),
                task_id: task_id.clone(),
                work_unit_id: second_unit.id.clone(),
                execution_id: second_execution.clone(),
                source_workspace_id: second_workspace.id.clone(),
                source_branch: second_workspace.branch.clone(),
                source_sha: second_sha.clone(),
                target_workspace_id: integration_workspace.id.clone(),
                target_branch: integration_workspace.branch.clone(),
                target_before_sha: before_conflict.clone(),
                operation_idempotency_key: conflict_idempotency_key.to_owned(),
                started_at: interrupted_at.clone(),
                created_at: interrupted_at,
            },
            event(
                "work_unit.integration_started",
                "work_unit_integration",
                &interrupted_attempt_id,
                &task_id,
                &human_id,
            ),
        )
        .await
        .expect("durable attempt exists before Git mutation");
        assert!(matches!(
            git::merge(&integration_path, &second_sha).await,
            Err(git::GitError::MergeConflict { .. })
        ));
        let conflict_batch = service
            .integrate(
                CollaborationActorSource::Human(human_id.clone()),
                &second_unit.id,
                &second_execution,
                conflict_idempotency_key,
            )
            .await
            .expect("conflict is recorded");
        assert_eq!(conflict_batch.items.len(), 1);
        assert_eq!(conflict_batch.items[0].outcome, "conflict");
        let conflict =
            WorkUnitRepo::get_integration_by_idempotency(&*db, &task_id, conflict_idempotency_key)
                .await
                .expect("parent integration lookup")
                .expect("parent integration exists");
        assert_eq!(conflict.outcome, WorkUnitIntegrationOutcome::Conflict);
        assert_eq!(conflict.source_sha, second_sha);
        assert_eq!(conflict.source_workspace_id, second_workspace.id);
        assert_eq!(conflict.target_before_sha, before_conflict);
        let child =
            WorkUnitRepositoryIntegrationRepo::get_by_parent_and_repo(&*db, &conflict.id, &repo_id)
                .await
                .expect("child integration lookup")
                .expect("child integration exists");
        assert_eq!(
            child.outcome,
            WorkUnitRepositoryIntegrationOutcome::Conflict
        );
        assert!(child.conflict_metadata_json.is_some());
        assert!(conflict.conflict_metadata_json.is_some());
        let parent_conflict_event_id: String = sqlx::query_scalar(
            "SELECT id FROM domain_event
             WHERE entity_type = 'work_unit_integration' AND entity_id = ?
               AND event_type = 'work_unit.integration_conflicted'
             ORDER BY sequence DESC LIMIT 1",
        )
        .bind(&conflict.id)
        .fetch_one(db.pool())
        .await
        .expect("legacy single-repo parent conflict event");
        let conflict_event_id: String = sqlx::query_scalar(
            "SELECT id FROM domain_event
             WHERE entity_type = 'work_unit_repository_integration' AND entity_id = ?
               AND event_type = 'work_unit.repository_integration_changed'
             ORDER BY sequence DESC LIMIT 1",
        )
        .bind(&child.id)
        .fetch_one(db.pool())
        .await
        .expect("exact repo integration conflict event");
        let conflict_event = db::DomainEventRepo::get_event(&*db, &conflict_event_id)
            .await
            .expect("conflict event lookup")
            .expect("conflict event");
        assert_eq!(conflict_event.entity_id, child.id);
        assert_eq!(
            git::get_current_sha(&integration_path).await.unwrap(),
            before_conflict
        );
        assert!(git::is_worktree_clean(&integration_path).await.unwrap());
        assert!(!git::detect_interrupted_merge(&integration_path)
            .await
            .unwrap());
        assert!(Path::new(&second_workspace.worktree_path).exists());
        let conflict_replay = service
            .integrate(
                CollaborationActorSource::Human(human_id.clone()),
                &second_unit.id,
                &second_execution,
                "integrate-conflicting-result",
            )
            .await
            .expect("conflict replay");
        assert_eq!(conflict_replay.items[0].integration_id, child.id);
        assert_eq!(
            git::get_current_sha(&integration_path).await.unwrap(),
            before_conflict
        );

        // Hold an integration claim from one service instance. A second
        // WorkUnitService has a distinct in-process lock manager, and
        // MergeService has another one; all three must observe the durable
        // Task operation claim before any integration-workspace mutation.
        let (recovery_unit, recovery_workspace, recovery_execution, recovery_sha) = add_result(
            &db,
            &manager,
            &repository_path,
            &task_id,
            &repo_id,
            &human_id,
            &agent_id,
            "crash before integration Git",
            "recovery-before.txt",
            "recover without replaying a completed merge\n",
            &before_conflict,
        )
        .await;
        let active_operation = service
            .integration_operations
            .acquire(
                &task_id,
                db::TaskIntegrationOperationKind::WorkUnitIntegration,
                "cross-service-integration-owner",
            )
            .await
            .expect("first service claims Task integration scope");
        let durable_claim = db::TaskIntegrationOperationRepo::get_active_for_task(&*db, &task_id)
            .await
            .expect("durable claim lookup")
            .expect("claim is persisted");
        assert_eq!(
            durable_claim.kind,
            db::TaskIntegrationOperationKind::WorkUnitIntegration
        );
        // Each service uses a separate pool against the same on-disk database,
        // plus its own local WorkspaceExecutionLockManager and OS lock handle.
        let competing_db = Arc::new(SqliteDb::new(
            create_sqlite_pool(&database_url)
                .await
                .expect("independent service database pool"),
        ));
        let competing_service = WorkUnitService::new(
            Arc::clone(&competing_db),
            Arc::clone(&event_bus),
            workspace_root.clone(),
            Arc::new(RepoCacheLockManager::default()),
            Arc::new(WorkspaceExecutionLockManager::default()),
        );
        let integration_head_before_competitors = git::get_current_sha(&integration_path)
            .await
            .expect("integration target head before competitors");
        let competing_integration = competing_service
            .integrate(
                CollaborationActorSource::Human(human_id.clone()),
                &recovery_unit.id,
                &recovery_execution,
                "recover-before-git",
            )
            .await;
        assert!(matches!(
            competing_integration,
            Err(ServiceError::Conflict(_))
        ));
        let merge_service = crate::MergeService::new(
            Arc::clone(&competing_db),
            Arc::clone(&event_bus),
            workspace_root.clone(),
        );
        assert!(matches!(
            merge_service.merge(task_id.clone()).await,
            Err(ServiceError::Conflict(_))
        ));
        RepoRepo::update(
            &*db,
            db::UpdateRepo {
                id: repo_id.clone(),
                name: None,
                local_path: None,
                remote_url: None,
                work_mode: Some(WorkMode::PullRequest),
                default_branch: None,
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("switch repo to PR mode for the publication contention path");
        assert!(matches!(
            merge_service.publish_pr(task_id.clone()).await,
            Err(ServiceError::Conflict(_))
        ));
        assert_eq!(
            git::get_current_sha(&integration_path).await.unwrap(),
            integration_head_before_competitors,
            "all competing operations fail before changing integration HEAD"
        );
        assert_eq!(
            db::TaskIntegrationOperationRepo::get_active_for_task(&*db, &task_id)
                .await
                .expect("active claim remains queryable")
                .expect("original claim remains active")
                .id,
            durable_claim.id
        );
        active_operation
            .finish(db::TaskIntegrationOperationStatus::Failed)
            .await
            .expect("release the test claim durably");
        let interrupted_owner = competing_service
            .integration_operations
            .acquire(
                &task_id,
                db::TaskIntegrationOperationKind::WorkUnitIntegration,
                "simulated-crashed-process",
            )
            .await
            .expect("second operation acquires after normal finish");
        let interrupted_operation_id: String = sqlx::query_scalar(
            "SELECT id FROM task_integration_operation WHERE task_id = ? AND status = 'running'",
        )
        .bind(&task_id)
        .fetch_one(db.pool())
        .await
        .expect("interrupted owner row");
        drop(interrupted_owner);
        let recovered_owner = service
            .integration_operations
            .acquire(
                &task_id,
                db::TaskIntegrationOperationKind::WorkUnitIntegration,
                "recovery-after-process-exit",
            )
            .await
            .expect("released process lock permits recovery");
        let abandoned_status: String =
            sqlx::query_scalar("SELECT status FROM task_integration_operation WHERE id = ?")
                .bind(&interrupted_operation_id)
                .fetch_one(db.pool())
                .await
                .expect("previous durable row remains auditable");
        assert_eq!(abandoned_status, "abandoned");
        recovered_owner
            .finish(db::TaskIntegrationOperationStatus::Failed)
            .await
            .expect("recovered claim closes");
        RepoRepo::update(
            &*db,
            db::UpdateRepo {
                id: repo_id.clone(),
                name: None,
                local_path: None,
                remote_url: None,
                work_mode: Some(WorkMode::DirectMerge),
                default_branch: None,
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("restore direct merge mode");

        // Simulate a crash after the running integration attempt is persisted
        // but before Git is touched. Recovery may retry because HEAD is still
        // the exact recorded target-before SHA.
        let untouched_attempt = begin_running_integration(
            &db,
            &task_id,
            &recovery_unit,
            &recovery_workspace,
            &recovery_execution,
            &recovery_sha,
            &integration_workspace,
            &integration_head_before_competitors,
            "recover-before-git",
            &human_id,
        )
        .await;
        let recovered_untouched = integrate_parent(
            &service,
            &db,
            CollaborationActorSource::Human(human_id.clone()),
            &recovery_unit.id,
            &recovery_execution,
            "recover-before-git",
        )
        .await;
        assert_eq!(recovered_untouched.id, untouched_attempt.id);
        assert_eq!(
            recovered_untouched.outcome,
            WorkUnitIntegrationOutcome::Success
        );

        // Simulate a crash after Git completed a fast-forward but before the
        // durable integration result was recorded. Recovery proves the exact
        // source SHA is already the target and converges to success.
        let after_untouched = recovered_untouched
            .target_after_sha
            .clone()
            .expect("successful target SHA");
        let (materialized_unit, materialized_workspace, materialized_execution, materialized_sha) =
            add_result(
                &db,
                &manager,
                &repository_path,
                &task_id,
                &repo_id,
                &human_id,
                &agent_id,
                "Git completed before durable success",
                "recovery-materialized.txt",
                "the exact result is already on target\n",
                &after_untouched,
            )
            .await;
        let materialized_attempt = begin_running_integration(
            &db,
            &task_id,
            &materialized_unit,
            &materialized_workspace,
            &materialized_execution,
            &materialized_sha,
            &integration_workspace,
            &after_untouched,
            "recover-after-git",
            &human_id,
        )
        .await;
        git::merge(&integration_path, &materialized_sha)
            .await
            .expect("previous attempt materializes the exact source commit");
        let materialized_head = git::get_current_sha(&integration_path)
            .await
            .expect("materialized target SHA");
        let recovered_materialized = integrate_parent(
            &service,
            &db,
            CollaborationActorSource::Human(human_id.clone()),
            &materialized_unit.id,
            &materialized_execution,
            "recover-after-git",
        )
        .await;
        assert_eq!(recovered_materialized.id, materialized_attempt.id);
        assert_eq!(
            recovered_materialized.outcome,
            WorkUnitIntegrationOutcome::Success
        );
        assert_eq!(
            recovered_materialized.target_after_sha.as_deref(),
            Some(materialized_head.as_str())
        );
        let replay_materialized = integrate_parent(
            &service,
            &db,
            CollaborationActorSource::Human(human_id.clone()),
            &materialized_unit.id,
            &materialized_execution,
            "recover-after-git",
        )
        .await;
        assert_eq!(replay_materialized.id, materialized_attempt.id);
        assert_eq!(
            git::get_current_sha(&integration_path).await.unwrap(),
            materialized_head
        );

        // An unrelated commit on the integration target cannot be attributed
        // to this attempt. Recovery records a mismatch and leaves that HEAD
        // untouched instead of merging on top or resetting it.
        let (mismatch_unit, mismatch_workspace, mismatch_execution, mismatch_sha) = add_result(
            &db,
            &manager,
            &repository_path,
            &task_id,
            &repo_id,
            &human_id,
            &agent_id,
            "unexpected target head",
            "recovery-mismatch-source.txt",
            "pinned source\n",
            &materialized_head,
        )
        .await;
        let mismatch_attempt = begin_running_integration(
            &db,
            &task_id,
            &mismatch_unit,
            &mismatch_workspace,
            &mismatch_execution,
            &mismatch_sha,
            &integration_workspace,
            &materialized_head,
            "recover-unexpected-head",
            &human_id,
        )
        .await;
        std::fs::write(
            integration_path.join("unattributed-target.txt"),
            "external\n",
        )
        .expect("external target change");
        let unexpected_head = git::commit_all(&integration_path, "unattributed target change")
            .await
            .expect("external target commit");
        let mismatch = integrate_parent(
            &service,
            &db,
            CollaborationActorSource::Human(human_id.clone()),
            &mismatch_unit.id,
            &mismatch_execution,
            "recover-unexpected-head",
        )
        .await;
        assert_eq!(mismatch.id, mismatch_attempt.id);
        assert_eq!(mismatch.outcome, WorkUnitIntegrationOutcome::Failed);
        assert!(mismatch
            .conflict_metadata_json
            .as_deref()
            .is_some_and(|metadata| metadata.contains("target_head_mismatch")));
        let mismatch_child =
            WorkUnitRepositoryIntegrationRepo::get_by_parent_and_repo(&*db, &mismatch.id, &repo_id)
                .await
                .expect("mismatch child lookup")
                .expect("mismatch child exists");
        assert_eq!(
            mismatch_child.outcome,
            WorkUnitRepositoryIntegrationOutcome::Failed
        );
        assert!(mismatch_child
            .conflict_metadata_json
            .as_deref()
            .is_some_and(|metadata| metadata.contains("target_head_mismatch")));
        assert!(
            db::DomainEventRepo::get_event(&*db, &parent_conflict_event_id)
                .await
                .expect("parent conflict event lookup")
                .is_some()
        );
        assert_eq!(
            git::get_current_sha(&integration_path).await.unwrap(),
            unexpected_head,
            "recovery never changes an unattributed target head"
        );

        // V183 does not invent child rows for a pre-M3 scalar success. A
        // replay still uses the old parent identity and exact primary repo.
        let legacy_parent_id = new_uuid_v4();
        let legacy_started_at = now_rfc3339();
        let legacy_parent = WorkUnitRepo::begin_integration(
            &*db,
            CreateWorkUnitIntegration {
                id: legacy_parent_id.clone(),
                task_id: task_id.clone(),
                work_unit_id: first_unit.id.clone(),
                execution_id: first_execution.clone(),
                source_workspace_id: first_workspace.id.clone(),
                source_branch: first_workspace.branch.clone(),
                source_sha: first_sha.clone(),
                target_workspace_id: integration_workspace.id.clone(),
                target_branch: integration_workspace.branch.clone(),
                target_before_sha: base_sha.clone(),
                operation_idempotency_key: "legacy-success-replay".to_owned(),
                started_at: legacy_started_at.clone(),
                created_at: legacy_started_at.clone(),
            },
            event(
                "work_unit.integration_started",
                "work_unit_integration",
                &legacy_parent_id,
                &task_id,
                &human_id,
            ),
        )
        .await
        .expect("legacy parent begins")
        .record;
        let legacy_finished_at = now_rfc3339();
        let legacy_parent = WorkUnitRepo::record_integration(
            &*db,
            RecordWorkUnitIntegration {
                id: legacy_parent.id.clone(),
                expected_version: legacy_parent.version,
                outcome: WorkUnitIntegrationOutcome::Success,
                target_after_sha: Some(after_first.clone()),
                conflict_metadata_json: None,
                finished_at: legacy_finished_at.clone(),
                updated_at: legacy_finished_at,
            },
            event(
                "work_unit.integration_succeeded",
                "work_unit_integration",
                &legacy_parent_id,
                &task_id,
                &human_id,
            ),
        )
        .await
        .expect("legacy parent success persists")
        .record;
        let legacy_replay = service
            .integrate(
                CollaborationActorSource::Human(human_id.clone()),
                &first_unit.id,
                &first_execution,
                "legacy-success-replay",
            )
            .await
            .expect("legacy scalar result projects to a repository item");
        assert_eq!(legacy_replay.items.len(), 1);
        assert_eq!(legacy_replay.items[0].integration_id, legacy_parent.id);
        assert_eq!(legacy_replay.items[0].repo_id, repo_id);
        assert_eq!(legacy_replay.items[0].source_sha, first_sha);
        assert_eq!(legacy_replay.items[0].outcome, "success");
        assert!(WorkUnitRepositoryIntegrationRepo::get_by_parent_and_repo(
            &*db,
            &legacy_parent.id,
            &repo_id,
        )
        .await
        .expect("no synthetic child lookup")
        .is_none());

        let cleanup = crate::workspace_cleanup::WorkspaceCleanupScheduler::new(
            Arc::clone(&db),
            Arc::clone(&event_bus),
            workspace_root.clone(),
        )
        .with_repo_cache_locks(Arc::clone(&repo_cache_locks));
        cleanup.set_workspace_exec_locks(Arc::clone(&integration_locks));

        let task = TaskRepo::get_by_id(&*db, &task_id, false)
            .await
            .expect("Task loads before lifecycle transition")
            .expect("Task exists");
        let lifecycle = db::TaskLifecycleRepo::get_task_lifecycle(&*db, &task_id)
            .await
            .expect("TaskLifecycle loads before repository Execution setup")
            .expect("TaskLifecycle exists");
        if lifecycle.state != db::TaskLifecycleState::Active {
            crate::task_lifecycle::TaskLifecycleService::new(
                Arc::clone(&db),
                Arc::clone(&event_bus),
            )
            .transition(crate::task_lifecycle::TransitionLifecycleInput {
                task_id: task_id.clone(),
                expected_task_version: task.version,
                to_state: db::TaskLifecycleState::Active,
                cause: crate::task_lifecycle::LifecycleCause::Actor(api_types::Actor::User {
                    user_id: Some(human_id.clone()),
                    source: api_types::UserActionSource::Api,
                }),
                reason_kind: Some("work_unit_integration_test".to_owned()),
                reason_ref: Some("repository Execution setup".to_owned()),
                idempotency_key: format!("activate-before-recovery:{task_id}"),
            })
            .await
            .expect("TaskLifecycle admits repository Execution");
        }
        let retryable_unit = service
            .create(
                CollaborationActorSource::Human(human_id.clone()),
                CreateWorkUnitInput {
                    task_id: task_id.clone(),
                    title: "recover cleaned WorkUnit workspace".to_owned(),
                    scope: "preserve branch commits after failed attempt".to_owned(),
                    execution_instructions: None,
                    role: "implementer".to_owned(),
                    parent_work_unit_id: None,
                    assigned_actor: Some(ActorRef::Agent(agent_id.clone())),
                    requires_integration: true,
                    provenance: None,
                    review_subject: None,
                    artifact_inputs: Vec::new(),
                    review_approval: None,
                },
            )
            .await
            .expect("open repository WorkUnit");
        service
            .prepare_workspace_group(
                CollaborationActorSource::Human(human_id.clone()),
                &retryable_unit.id,
            )
            .await
            .expect("WorkUnit WorkspaceGroup prepares");
        let original_workspace =
            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*db, &retryable_unit.id)
                .await
                .expect("WorkUnit repository workspaces")
                .into_iter()
                .find(|workspace| workspace.repo_id == task.repo_id.as_deref().unwrap())
                .expect("primary repository Workspace prepares");
        let first_attempt = running_repository_execution(
            &db,
            &task_id,
            &original_workspace.id,
            &agent_id,
            original_workspace.before_sha.as_deref().unwrap(),
        )
        .await;
        let first_attempt_id = first_attempt.id.clone();
        service
            .bind_execution(
                CollaborationActorSource::Execution(recovery_execution.clone()),
                &retryable_unit.id,
                retryable_unit.version,
                first_attempt,
            )
            .await
            .expect("first exact WorkUnit Execution and lease bind");
        let first_worktree = Path::new(&original_workspace.worktree_path);
        cleanup
            .cleanup_now(original_workspace.id.clone())
            .await
            .expect("active Execution prevents cleanup admission");
        assert!(first_worktree.exists());
        assert_eq!(
            WorkspaceRepo::get_by_id(&*db, &original_workspace.id)
                .await
                .expect("active Workspace lookup")
                .expect("Workspace remains present")
                .status,
            WorkspaceStatus::Ready
        );
        std::fs::write(
            first_worktree.join("kept-commit.txt"),
            "branch survives cleanup\n",
        )
        .expect("WorkUnit change writes");
        let preserved_commit = git::commit_all(first_worktree, "preserved failed-attempt commit")
            .await
            .expect("WorkUnit commit exists on its branch");
        ExecutionRepo::update(
            &*db,
            UpdateExecution {
                id: first_attempt_id.clone(),
                status: Some(ExecutionStatus::Failed),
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
                error: Some(Some("simulated worker failure after commit".to_owned())),
                executor_config_snapshot_json: None,
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("failed attempt remains historical");
        assert!(
            db::WorkspaceLeaseRepo::list_active_for_work_unit(&*db, &retryable_unit.id,)
                .await
                .expect("failed attempt lease lookup")
                .is_empty()
        );
        let failed_lease_status: String =
            sqlx::query_scalar("SELECT status FROM workspace_lease WHERE execution_id = ?")
                .bind(&first_attempt_id)
                .fetch_one(db.pool())
                .await
                .expect("failed attempt lease remains auditable");
        assert_eq!(
            failed_lease_status, "revoked",
            "terminal Execution commits lease revocation atomically"
        );
        WorkspaceRepo::claim_work_unit_cleanup(
            &*db,
            &original_workspace.id,
            &task_id,
            &retryable_unit.id,
            &now_rfc3339(),
        )
        .await
        .expect("durable cleanup claim survives a process restart")
        .expect("stopped Execution has no active lease authority");
        assert!(WorkspaceRepo::list_pending_cleanup(&*db, &now_rfc3339())
            .await
            .expect("Cleaning Workspaces are recovery candidates")
            .iter()
            .any(|pending| pending.id == original_workspace.id));
        cleanup
            .cleanup_now(original_workspace.id.clone())
            .await
            .expect("resume cleanup from Cleaning while the exact branch exists");
        assert!(!first_worktree.exists());
        assert!(Path::new(&second_workspace.worktree_path).exists());
        assert!(integration_path.exists());
        assert!(
            git::branch_exists(&repository_path, &second_workspace.branch)
                .await
                .expect("sibling branch remains untouched")
        );
        assert!(
            git::branch_exists(&repository_path, &original_workspace.branch)
                .await
                .expect("preserved branch lookup")
        );
        assert_eq!(
            WorkspaceRepo::get_by_id(&*db, &original_workspace.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            WorkspaceStatus::Cleaned
        );
        service
            .prepare_workspace_group(
                CollaborationActorSource::Human(human_id.clone()),
                &retryable_unit.id,
            )
            .await
            .expect("Cleaned WorkspaceGroup member recovers from its branch");
        let recovered_workspace =
            WorkUnitWorkspaceRepo::list_by_work_unit_id(&*db, &retryable_unit.id)
                .await
                .expect("recovered WorkUnit repository workspaces")
                .into_iter()
                .find(|workspace| workspace.repo_id == task.repo_id.as_deref().unwrap())
                .expect("recovered primary repository Workspace");
        assert_eq!(recovered_workspace.id, original_workspace.id);
        assert_eq!(recovered_workspace.branch, original_workspace.branch);
        assert_eq!(
            recovered_workspace.before_sha,
            original_workspace.before_sha
        );
        assert_eq!(
            git::get_current_sha(Path::new(&recovered_workspace.worktree_path))
                .await
                .expect("recovered branch head"),
            preserved_commit
        );
        assert_eq!(recovered_workspace.status, WorkspaceStatus::Ready);
        let retry_attempt = running_repository_execution(
            &db,
            &task_id,
            &recovered_workspace.id,
            &agent_id,
            &preserved_commit,
        )
        .await;
        let retry_attempt_id = retry_attempt.id.clone();
        service
            .bind_execution(
                CollaborationActorSource::Execution(recovery_execution.clone()),
                &retryable_unit.id,
                retryable_unit.version,
                retry_attempt,
            )
            .await
            .expect("retry binds to the recovered Workspace");
        let retry_lease =
            db::WorkspaceLeaseRepo::list_active_for_work_unit(&*db, &retryable_unit.id)
                .await
                .expect("retried WorkUnit lease lookup")
                .into_iter()
                .next()
                .expect("retry receives exact active lease");
        assert_eq!(
            retry_lease.workspace_id.as_deref(),
            Some(original_workspace.id.as_str())
        );
        assert_eq!(retry_lease.execution_id, retry_attempt_id);
        ExecutionRepo::update(
            &*db,
            UpdateExecution {
                id: retry_attempt_id.clone(),
                status: Some(ExecutionStatus::Cancelled),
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
                updated_at: now_rfc3339(),
            },
        )
        .await
        .expect("retry attempt can stop");
        assert!(
            db::WorkspaceLeaseRepo::list_active_for_work_unit(&*db, &retryable_unit.id)
                .await
                .expect("retry lease lookup")
                .is_empty()
        );
        let retry_lease_status: String =
            sqlx::query_scalar("SELECT status FROM workspace_lease WHERE execution_id = ?")
                .bind(&retry_attempt_id)
                .fetch_one(db.pool())
                .await
                .expect("cancelled retry lease remains auditable");
        assert_eq!(
            retry_lease_status, "revoked",
            "terminal Execution commits lease revocation atomically"
        );
        cleanup
            .cleanup_now(recovered_workspace.id.clone())
            .await
            .expect("clean recovered exact Workspace");

        WorkspaceRepo::claim_work_unit_cleanup(
            &*db,
            &second_workspace.id,
            &task_id,
            &second_unit.id,
            &now_rfc3339(),
        )
        .await
        .expect("second sibling cleanup claim commits")
        .expect("second sibling has no active authority");
        manager
            .cleanup_work_unit_worktree(
                &repository_path.to_string_lossy(),
                &task_id,
                &second_unit.id,
                &second_workspace.id,
                &repo_id,
            )
            .await
            .expect("simulate process exit after removing only the second worktree");
        cleanup
            .cleanup_now(second_workspace.id.clone())
            .await
            .expect("resume cleanup when the exact branch remains but worktree is gone");
        assert!(!Path::new(&second_workspace.worktree_path).exists());
        assert!(Path::new(&first_workspace.worktree_path).exists());
        assert!(integration_path.exists());
        assert!(
            git::branch_exists(&repository_path, &second_workspace.branch)
                .await
                .expect("WorkUnit branch lookup")
        );
        assert_eq!(
            WorkspaceRepo::get_by_id(&*db, &second_workspace.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            WorkspaceStatus::Cleaned
        );

        let (missing_branch_unit, missing_branch_workspace, _, _) = add_result(
            &db,
            &manager,
            &repository_path,
            &task_id,
            &repo_id,
            &human_id,
            &agent_id,
            "missing cleanup branch",
            "missing-branch.txt",
            "preserve or require explicit recovery\n",
            &base_sha,
        )
        .await;
        WorkspaceRepo::claim_work_unit_cleanup(
            &*db,
            &missing_branch_workspace.id,
            &task_id,
            &missing_branch_unit.id,
            &now_rfc3339(),
        )
        .await
        .expect("missing-branch cleanup claim commits")
        .expect("completed WorkUnit has no active execution or lease");
        let missing_branch_group =
            WorkspaceRepo::get_group_by_work_unit_id(&*db, &missing_branch_unit.id)
                .await
                .expect("WorkspaceGroup lookup")
                .expect("single-repository WorkUnit has its persisted WorkspaceGroup");
        manager
            .cleanup_group_worktree(
                &repository_path.to_string_lossy(),
                &task_id,
                &missing_branch_unit.id,
                &missing_branch_group.id,
                &repo_id,
            )
            .await
            .expect("simulate crash after worktree removal");
        run_git(
            &repository_path,
            &["branch", "-D", &missing_branch_workspace.branch],
        )
        .await;
        cleanup
            .cleanup_now(missing_branch_workspace.id.clone())
            .await
            .expect("scheduled cleanup reports a durable recovery-required state");
        let missing_branch_record = WorkspaceRepo::get_by_id(&*db, &missing_branch_workspace.id)
            .await
            .expect("missing-branch workspace lookup")
            .expect("workspace remains available for explicit recovery");
        assert_eq!(missing_branch_record.status, WorkspaceStatus::Cleaning);
        assert!(missing_branch_record
            .error
            .as_deref()
            .is_some_and(|error| error.contains("explicit recovery or reset is required")));
        assert!(Path::new(&first_workspace.worktree_path).exists());
        assert!(integration_path.exists());

        cleanup
            .schedule(&integration_workspace.id, Duration::ZERO)
            .await
            .expect("integration cleanup schedule");
        cleanup
            .cleanup_now(integration_workspace.id.clone())
            .await
            .expect("integration workspace remains protected");
        assert!(integration_path.exists());
        assert_eq!(
            WorkspaceRepo::get_by_id(&*db, &integration_workspace.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            WorkspaceStatus::Ready
        );

        let readiness_unit = service
            .create(
                CollaborationActorSource::Human(human_id.clone()),
                CreateWorkUnitInput {
                    task_id: task_id.clone(),
                    title: "allocation readiness".to_owned(),
                    scope: "check active membership".to_owned(),
                    execution_instructions: None,
                    role: "implementer".to_owned(),
                    parent_work_unit_id: None,
                    assigned_actor: Some(ActorRef::Agent(agent_id.clone())),
                    requires_integration: false,
                    provenance: None,
                    review_subject: None,
                    artifact_inputs: Vec::new(),
                    review_approval: None,
                },
            )
            .await
            .expect("assigned WorkUnit");
        let ready = service
            .readiness(
                CollaborationActorSource::Human(human_id.clone()),
                &readiness_unit.id,
            )
            .await
            .expect("active allocation readiness");
        assert!(ready.runnable);
        assert!(!ready.ready_for_allocation);

        let membership = RoleMembershipRepo::list_by_role(&*db, &task_role_id, true)
            .await
            .expect("TaskRole memberships")
            .into_iter()
            .find(|membership| membership.actor_id == agent_id)
            .expect("Agent membership");
        let suspended = RoleMembershipRepo::update(
            &*db,
            UpdateRoleMembership {
                id: membership.id.clone(),
                expected_version: membership.version,
                status: RoleMembershipStatus::Suspended,
                updated_at: now_rfc3339(),
                ended_at: None,
            },
        )
        .await
        .expect("suspend allocation membership");
        let not_ready = service
            .readiness(
                CollaborationActorSource::Human(human_id.clone()),
                &readiness_unit.id,
            )
            .await
            .expect("suspended allocation readiness");
        assert!(!not_ready.runnable);
        assert!(not_ready.ready_for_allocation);

        RoleMembershipRepo::update(
            &*db,
            UpdateRoleMembership {
                id: suspended.id,
                expected_version: suspended.version,
                status: RoleMembershipStatus::Ended,
                updated_at: now_rfc3339(),
                ended_at: Some(now_rfc3339()),
            },
        )
        .await
        .expect("end allocation membership");
        let ended_not_ready = service
            .readiness(
                CollaborationActorSource::Human(human_id),
                &readiness_unit.id,
            )
            .await
            .expect("ended allocation readiness");
        assert!(!ended_not_ready.runnable);
        assert!(ended_not_ready.ready_for_allocation);
    }

    #[tokio::test]
    async fn automatic_plan_result_integrates_locally_and_schedules_exact_range_review() {
        let temp = TempDir::new().expect("temporary directory");
        let pool = create_sqlite_pool("sqlite::memory:").await.expect("pool");
        run_migrations(&pool).await.expect("migrations");
        let db = Arc::new(SqliteDb::new(pool));
        let event_bus = Arc::new(EventBus::new(64));
        let now = now_rfc3339();
        let repository_path = temp.path().join("repository");
        std::fs::create_dir_all(&repository_path).expect("repository directory");
        git::init(&repository_path).await.expect("git init");
        run_git(&repository_path, &["checkout", "-B", "main"]).await;
        std::fs::write(repository_path.join("base.txt"), "base\n").expect("base file");
        let base_sha = git::commit_all(&repository_path, "initial")
            .await
            .expect("base commit");

        let project_id = new_uuid_v4();
        let task_id = new_uuid_v4();
        let repo_id = new_uuid_v4();
        let owner_id = new_uuid_v4();
        let reviewer_id = new_uuid_v4();
        let implementer_role_id = new_uuid_v4();
        let reviewer_role_id = new_uuid_v4();
        db::UserRepo::create_user(
            &*db,
            &db::User {
                id: owner_id.clone(),
                email: "auto-plan-owner@example.invalid".to_owned(),
                password_hash: "unused".to_owned(),
                display_name: None,
                is_admin: false,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("owner");
        db::UserRepo::create_user(
            &*db,
            &db::User {
                id: reviewer_id.clone(),
                email: "auto-plan-reviewer@example.invalid".to_owned(),
                password_hash: "unused".to_owned(),
                display_name: None,
                is_admin: false,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("reviewer");
        ProjectRepo::create(
            &*db,
            CreateProject {
                id: project_id.clone(),
                name: "Auto plan".to_owned(),
                settings: "{}".to_owned(),
                primary_repo_id: None,
                owner_id: Some(owner_id.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Project");
        RepoRepo::create(
            &*db,
            CreateRepo {
                id: repo_id.clone(),
                project_id: project_id.clone(),
                name: "repository".to_owned(),
                remote_url: repository_path.to_string_lossy().into_owned(),
                local_path: Some(repository_path.to_string_lossy().into_owned()),
                work_mode: WorkMode::DirectMerge,
                default_branch: "main".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Repo");
        let task = TaskRepo::create(
            &*db,
            CreateTask {
                id: task_id.clone(),
                project_id: project_id.clone(),
                repo_id: Some(repo_id.clone()),
                parent_task_id: None,
                title: "Automatic integration".to_owned(),
                description: None,
                lifecycle_state: db::TaskLifecycleState::Ready,
                is_automation: false,
                priority: 0,
                repositories: Vec::new(),
                subtask_order: None,
                merge_config: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Task");
        TaskRoleRepo::create(
            &*db,
            CreateTaskRole {
                id: implementer_role_id.clone(),
                task_id: task.id.clone(),
                role: "implementer".to_owned(),
                coordination_mode: Some(CoordinationMode::Independent),
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("implementer role");
        let reviewer_configuration = serde_json::json!({
            "schema_version": 1,
            "capabilities": ["formal_review"],
            "rework": null,
        })
        .to_string();
        TaskRoleRepo::create_with_configuration(
            &*db,
            CreateTaskRole {
                id: reviewer_role_id.clone(),
                task_id: task.id.clone(),
                role: "reviewer".to_owned(),
                coordination_mode: Some(CoordinationMode::Independent),
                policy_json: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            &reviewer_configuration,
        )
        .await
        .expect("reviewer role");
        let agent_id = new_uuid_v4();
        db::AgentRepo::create_identity_with_profile(
            &*db,
            CreateAgentIdentity {
                id: agent_id.clone(),
                name: "Plan result worker".to_owned(),
                description: None,
                max_concurrent_tasks: 4,
                heartbeat_interval_seconds: 30,
                max_missed_heartbeats: 3,
                status: db::AgentStatus::Idle,
                last_heartbeat_at: None,
                is_default: false,
                paused: false,
                owner_id: Some(owner_id.clone()),
                visibility: "account".to_owned(),
                account_permission_ceiling: "{}".to_owned(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
            CreateAgentProfile {
                id: new_uuid_v4(),
                identity_id: agent_id.clone(),
                backend_kind: "cli".to_owned(),
                executor_type: "codex".to_owned(),
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_policy: None,
                prompt_template: None,
                capabilities_json: "[]".to_owned(),
                tool_policy_json: "{}".to_owned(),
                config_json: "{}".to_owned(),
                credential_ref: None,
                daemon_id: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("result Agent");
        for (role_id, actor_kind, actor_id) in [
            (&implementer_role_id, ActorKind::Human, &owner_id),
            (&implementer_role_id, ActorKind::Agent, &agent_id),
            (&reviewer_role_id, ActorKind::Human, &reviewer_id),
        ] {
            RoleMembershipRepo::add(
                &*db,
                CreateRoleMembership {
                    id: new_uuid_v4(),
                    task_role_id: role_id.clone(),
                    actor_kind,
                    actor_id: actor_id.clone(),
                    status: RoleMembershipStatus::Active,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
            )
            .await
            .expect("membership");
        }
        let workspace_root = temp.path().join("workspaces");
        let manager = WorkspaceManager::new(workspace_root.clone());
        let integration_path = manager
            .create_worktree_named(
                &repository_path.to_string_lossy(),
                &task.id,
                "repository",
                "main",
            )
            .await
            .expect("Task integration worktree");
        let _integration_workspace = WorkspaceRepo::create(
            &*db,
            CreateWorkspace {
                id: new_uuid_v4(),
                task_id: task.id.clone(),
                repo_id: repo_id.clone(),
                worktree_path: integration_path.to_string_lossy().into_owned(),
                branch: workspace::task_branch_name(&task.id),
                status: WorkspaceStatus::Ready,
                before_sha: Some(base_sha.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("Task integration Workspace");
        let plan_content = serde_json::json!({
            "schema_version": 1,
            "task_version": task.version,
            "work_units": [],
        })
        .to_string();
        let plan_artifact_id = new_uuid_v4();
        let plan_digest = hex::encode(Sha256::digest(plan_content.as_bytes()));
        let repository_set = RepoCacheLockManager::default();
        let integration_locks = WorkspaceExecutionLockManager::default();
        let service = WorkUnitService::new(
            Arc::clone(&db),
            Arc::clone(&event_bus),
            workspace_root.clone(),
            Arc::new(repository_set),
            Arc::new(integration_locks),
        );
        let unit = service
            .create(
                CollaborationActorSource::Human(owner_id.clone()),
                CreateWorkUnitInput {
                    task_id: task.id.clone(),
                    title: "Implement the plan result".to_owned(),
                    scope: "Create the exact repository result.".to_owned(),
                    execution_instructions: None,
                    role: "implementer".to_owned(),
                    parent_work_unit_id: None,
                    assigned_actor: Some(ActorRef::Agent(agent_id.clone())),
                    requires_integration: true,
                    provenance: None,
                    review_subject: None,
                    artifact_inputs: Vec::new(),
                    review_approval: None,
                },
            )
            .await
            .expect("plan WorkUnit");
        let workspace_group_id = new_uuid_v4();
        let group_root = manager
            .work_unit_group_path(&task.id, &unit.id, &workspace_group_id)
            .expect("WorkspaceGroup root");
        tokio::fs::create_dir_all(&group_root)
            .await
            .expect("WorkspaceGroup root");
        WorkspaceRepo::create_group_for_work_unit(
            &*db,
            db::CreateWorkspaceGroup {
                id: workspace_group_id.clone(),
                task_id: task.id.clone(),
                work_unit_id: unit.id.clone(),
                root_path: group_root.to_string_lossy().into_owned(),
                created_at: now.clone(),
            },
        )
        .await
        .expect("WorkspaceGroup");
        let workspace_id = new_uuid_v4();
        let (worktree_path, source_branch) = manager
            .create_group_worktree(
                &repository_path.to_string_lossy(),
                workspace::GroupWorktreeIdentity {
                    task_id: &task.id,
                    work_unit_id: &unit.id,
                    group_id: &workspace_group_id,
                    workspace_id: &workspace_id,
                    repo_id: &repo_id,
                },
                &base_sha,
                false,
            )
            .await
            .expect("WorkUnit worktree");
        let source_workspace = WorkUnitWorkspaceRepo::create_for_work_unit(
            &*db,
            db::CreateWorkUnitWorkspace {
                workspace: CreateWorkspace {
                    id: workspace_id.clone(),
                    task_id: task.id.clone(),
                    repo_id: repo_id.clone(),
                    worktree_path: worktree_path.to_string_lossy().into_owned(),
                    branch: source_branch,
                    status: WorkspaceStatus::Ready,
                    before_sha: Some(base_sha.clone()),
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
                work_unit_id: unit.id.clone(),
                workspace_group_id: workspace_group_id.clone(),
            },
        )
        .await
        .expect("WorkUnit Workspace");
        std::fs::write(worktree_path.join("result.txt"), "exact result\n").expect("result file");
        let result_sha = git::commit_all(&worktree_path, "Exact plan result")
            .await
            .expect("result commit");
        let execution_id = new_uuid_v4();
        sqlx::query(
            "INSERT INTO execution (
                 id, task_id, agent_id, role, status, workspace_id, before_sha,
                 created_at, updated_at, actor_kind, actor_id, work_unit_id,
                 work_unit_version
             ) VALUES (?, ?, ?, 'implementer', 'running', ?, ?, ?, ?,
                       'agent', ?, ?, 1)",
        )
        .bind(&execution_id)
        .bind(&task.id)
        .bind(&agent_id)
        .bind(&source_workspace.id)
        .bind(&base_sha)
        .bind(&now)
        .bind(&now)
        .bind(&agent_id)
        .bind(&unit.id)
        .execute(db.pool())
        .await
        .expect("running result Execution admission");
        sqlx::query(
            "UPDATE execution SET status = 'completed', after_sha = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(&result_sha)
        .bind(&now)
        .bind(&execution_id)
        .execute(db.pool())
        .await
        .expect("completed result Execution");
        db::CollaborationRepo::create_artifact(
            &*db,
            db::CreateArtifact {
                id: plan_artifact_id.clone(),
                task_id: task.id.clone(),
                kind: db::ArtifactKind::WorkUnitPlan,
                storage_kind: db::ArtifactStorageKind::Inline,
                content: Some(plan_content),
                content_ref: None,
                metadata_json: "{}".to_owned(),
                digest: Some(plan_digest.clone()),
                producer_execution_id: execution_id.clone(),
                created_at: now.clone(),
            },
            event(
                "artifact.created",
                "artifact",
                &plan_artifact_id,
                &task.id,
                &owner_id,
            ),
        )
        .await
        .expect("plan Artifact with exact result producer");
        service
            .transition_system(&unit.id, unit.version, WorkUnitStatus::Completed, None)
            .await
            .expect("technical completion");
        let request_id = new_uuid_v4();
        let materialization_id = new_uuid_v4();
        let receipt_digest = hex::encode(Sha256::digest(b"plan-materialization-receipt"));
        sqlx::query(
            "INSERT INTO task_coordination_request (
                 id, task_id, authorization_version, mode, brief_json, objective_digest,
                 request_digest, idempotency_key, state, wake_id, execution_id,
                 plan_artifact_id, failure_code, failure_message, version, created_at,
                 updated_at, completed_at
             ) VALUES (?, ?, 4, 'prepare_and_execute', '{}', ?, ?, 'auto-plan-request',
                       'materialized', NULL, NULL, ?, NULL, NULL, 1, ?, ?, ?)",
        )
        .bind(&request_id)
        .bind(&task.id)
        .bind(hex::encode(Sha256::digest(b"objective")))
        .bind(hex::encode(Sha256::digest(b"request")))
        .bind(&plan_artifact_id)
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("coordination request");
        sqlx::query(
            "INSERT INTO task_coordination_plan (
                 artifact_id, task_id, request_id, authorization_version, plan_digest,
                 state, proposal_id, decision_id, version, created_at, updated_at
             ) VALUES (?, ?, ?, 4, ?, 'materialized', NULL, NULL, 4, ?, ?)",
        )
        .bind(&plan_artifact_id)
        .bind(&task.id)
        .bind(&request_id)
        .bind(&plan_digest)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("coordination plan");
        sqlx::query(
            "INSERT INTO task_coordination_materialization (
                 id, task_id, request_id, plan_artifact_id, plan_digest,
                 authorization_version, task_version_before, task_version_after,
                 work_unit_ids_json, receipt_digest, created_by, created_at
             ) VALUES (?, ?, ?, ?, ?, 4, 1, 1, ?, ?, ?, ?)",
        )
        .bind(&materialization_id)
        .bind(&task.id)
        .bind(&request_id)
        .bind(&plan_artifact_id)
        .bind(&plan_digest)
        .bind(serde_json::json!([unit.id]).to_string())
        .bind(&receipt_digest)
        .bind(&owner_id)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect("materialization receipt");
        sqlx::query(
            "UPDATE task_coordination
             SET mode = 'prepare_and_execute', authorization_version = 4,
                 coordinator_task_role_id = ?, coordinator_actor_kind = 'human',
                 coordinator_actor_id = ?, revoked_at = NULL, team_stale = 0
             WHERE task_id = ?",
        )
        .bind(&implementer_role_id)
        .bind(&owner_id)
        .bind(&task.id)
        .execute(db.pool())
        .await
        .expect("current prepare_and_execute authorization");
        let current_task = TaskRepo::get_by_id(&*db, &task.id, false)
            .await
            .expect("Task lookup")
            .expect("Task");
        let lifecycle = db::TaskLifecycleRepo::get_task_lifecycle(&*db, &task.id)
            .await
            .expect("TaskLifecycle lookup")
            .expect("TaskLifecycle");
        crate::task_lifecycle::TaskLifecycleService::new(Arc::clone(&db), Arc::clone(&event_bus))
            .launch_task(
                &task.id,
                current_task.version,
                lifecycle.version,
                &api_types::ActorRef::Human(owner_id.clone()),
                "auto-plan-launch",
            )
            .await
            .expect("running Task dispatch");
        let policy = db::ReviewPolicyDocument {
            schema_version: 1,
            risk_class: db::ReviewRiskClass::R1,
            coverage_required: true,
            trigger_mode: db::ReviewTriggerMode::Auto,
            reviewer_role: "reviewer".to_owned(),
            required_reviewers: 1,
            require_human: true,
            size_threshold: db::ReviewSizeThreshold {
                changed_lines: 800,
                changed_files: 25,
            },
            coordinator_may_request: true,
            max_checkpoints_per_repo: 12,
        };
        let policy_digest =
            crate::review_range::ReviewPolicyService::digest(&policy).expect("policy digest");
        let current_policy_revision: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM task_review_policy_revision
             WHERE task_id = ? AND state = 'current'",
        )
        .bind(&task.id)
        .fetch_optional(db.pool())
        .await
        .expect("current review policy revision");
        db::ReviewPolicyRepo::write_task_review_policy(
            &*db,
            db::WriteTaskReviewPolicy {
                task_id: task.id.clone(),
                expected_revision: current_policy_revision,
                policy,
                digest: policy_digest,
                source: db::ReviewPolicySource::Owner,
                created_by_user_id: owner_id.clone(),
                gate_revisions: Vec::new(),
                initial_bases: Vec::new(),
                events: Vec::new(),
                created_at: now.clone(),
            },
        )
        .await
        .expect("Task review policy");
        let admission = service
            .auto_integration_admission(&unit.id)
            .await
            .expect("automatic admission preflight")
            .expect("exact plan result admits");
        assert_eq!(
            admission.source.kind,
            db::WorkUnitAutoIntegrationSourceKind::PlanMaterialization
        );
        assert!(service
            .continue_automatic_integration(&unit.id)
            .await
            .expect("automatic local integration"));
        let parent = WorkUnitRepo::get_integration_by_idempotency(
            &*db,
            &task.id,
            &admission.idempotency_key,
        )
        .await
        .expect("parent integration lookup")
        .expect("parent integration");
        assert_eq!(parent.outcome, WorkUnitIntegrationOutcome::Success);
        let child =
            WorkUnitRepositoryIntegrationRepo::get_by_parent_and_repo(&*db, &parent.id, &repo_id)
                .await
                .expect("child integration lookup")
                .expect("child integration");
        assert_eq!(child.outcome, WorkUnitRepositoryIntegrationOutcome::Success);
        assert_eq!(child.target_after_sha, parent.target_after_sha);
        let receipt = WorkUnitRepo::get_auto_integration_receipt_by_key(
            &*db,
            &task.id,
            &admission.idempotency_key,
        )
        .await
        .expect("receipt lookup")
        .expect("receipt");
        assert_eq!(receipt.state, db::WorkUnitAutoIntegrationState::Succeeded);
        assert_eq!(
            receipt.work_unit_integration_id.as_deref(),
            Some(parent.id.as_str())
        );
        assert!(integration_path.join("result.txt").exists());
        assert!(!service
            .continue_automatic_integration(&unit.id)
            .await
            .expect("terminal receipt replay"));
        let integration_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM work_unit_integration WHERE task_id = ? AND work_unit_id = ?",
        )
        .bind(&task.id)
        .bind(&unit.id)
        .fetch_one(db.pool())
        .await
        .expect("integration count");
        assert_eq!(integration_count, 1);
        let created =
            crate::review_range::ReviewScheduler::new(Arc::clone(&db), workspace_root.clone())
                .with_event_bus(Arc::clone(&event_bus))
                .reconcile_task(&task.id)
                .await
                .expect("review scheduler reconciliation");
        assert!(
            created >= 1,
            "integration success must create a range checkpoint"
        );
        let checkpoints: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT id, head_commit, state FROM review_checkpoint
             WHERE task_id = ? AND repo_id = ? ORDER BY created_at DESC, id DESC",
        )
        .bind(&task.id)
        .bind(&repo_id)
        .fetch_all(db.pool())
        .await
        .expect("review checkpoints");
        assert_eq!(checkpoints.len(), 1);
        assert_eq!(
            checkpoints[0].1,
            parent.target_after_sha.clone().expect("integrated head")
        );
        let (review_work_unit_id, assigned_actor_id, role): (String, Option<String>, String) =
            sqlx::query_as(
                "SELECT range.review_work_unit_id, unit.assigned_actor_id, unit.role
                 FROM work_unit_review_range range
                 JOIN work_unit unit ON unit.id = range.review_work_unit_id
                 WHERE range.checkpoint_id = ?",
            )
            .bind(&checkpoints[0].0)
            .fetch_one(db.pool())
            .await
            .expect("exact range reviewer");
        assert_eq!(role, "reviewer");
        assert_eq!(assigned_actor_id.as_deref(), Some(reviewer_id.as_str()));
        assert_eq!(
            review_work_unit_id,
            format!("review-{}-1", checkpoints[0].0)
        );
    }
}
