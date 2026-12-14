//! Conflicts become exact, bounded coordinator plans. Old results and failed
//! receipts remain immutable; reconciliation happens in a new isolated WorkUnit.
use super::*;
use crate::review_range::coverage::{ReviewCoverageService, ReviewCoverageStatus};
use db::{ExecutionRepo, ReviewPolicyRepo, WorkUnitRepositoryIntegrationRepo, WorkspaceRepo};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoverySource {
    repo_id: String,
    source_sha: String,
    target_workspace_id: String,
}

impl TaskCoordinationService {
    /// A bounded durable scan also recovers conflicts committed before startup.
    /// Only one recovery per Task advances at a time: later work sees the newly
    /// integrated/reviewed head instead of preparing overlapping stale bases.
    pub async fn process_integration_recoveries(&self, limit: i64) -> Result<()> {
        // A crash after the successful settlement cannot leave a phantom
        // pending recovery. This recognizes an existing immutable receipt only.
        sqlx::query("UPDATE work_unit_integration_recovery SET state='resolved',detail='Recovered integration succeeded',updated_at=? WHERE state NOT IN ('resolved','superseded') AND EXISTS(SELECT 1 FROM work_unit_integration p WHERE p.operation_idempotency_key='integration-recovery-settle:'||work_unit_integration_recovery.id AND p.outcome='success')")
            .bind(now_rfc3339()).execute(self.db.pool()).await?;
        sqlx::query("UPDATE work_unit_integration_recovery SET state='superseded',detail='The exact original result was integrated by another operation',updated_at=? WHERE state NOT IN ('resolved','superseded') AND EXISTS(SELECT 1 FROM work_unit_integration p WHERE p.work_unit_id=work_unit_integration_recovery.source_work_unit_id AND p.execution_id=work_unit_integration_recovery.source_execution_id AND p.outcome='success' AND p.operation_idempotency_key!='integration-recovery-settle:'||work_unit_integration_recovery.id)")
            .bind(now_rfc3339()).execute(self.db.pool()).await?;
        // A newly saved Human authorization permits a new bounded plan, not
        // reuse of an old team/envelope snapshot. Keep each previous attempt.
        sqlx::query("UPDATE work_unit_integration_recovery SET state='superseded',detail='A newer Human authorization owns recovery planning',updated_at=? WHERE state NOT IN ('resolved','superseded') AND EXISTS(SELECT 1 FROM task_coordination c JOIN task_dispatch d ON d.task_id=c.task_id WHERE c.task_id=work_unit_integration_recovery.task_id AND c.authorization_version!=work_unit_integration_recovery.authorization_version AND c.mode='prepare_and_execute' AND c.revoked_at IS NULL AND c.team_stale=0 AND d.state='running' AND json_extract(c.envelope_json,'$.allow_repository_write')=1 AND json_extract(c.envelope_json,'$.allow_integration')=1)")
            .bind(now_rfc3339()).execute(self.db.pool()).await?;
        let tasks: Vec<String> = sqlx::query_scalar(
            "SELECT c.task_id FROM task_coordination c JOIN task_dispatch d ON d.task_id=c.task_id
             JOIN task_lifecycle l ON l.task_id=c.task_id
             WHERE c.mode='prepare_and_execute' AND c.revoked_at IS NULL AND c.team_stale=0
             AND d.state='running' AND l.state IN ('backlog','ready','active')
             AND json_extract(c.envelope_json,'$.allow_repository_write')=1
             AND json_extract(c.envelope_json,'$.allow_integration')=1
             AND EXISTS (SELECT 1 FROM work_unit_integration i WHERE i.task_id=c.task_id AND i.outcome='conflict'
                         AND NOT EXISTS (SELECT 1 FROM work_unit_integration s WHERE s.work_unit_id=i.work_unit_id AND s.outcome='success'))
             ORDER BY c.task_id LIMIT ?")
            .bind(limit.clamp(1,100)).fetch_all(self.db.pool()).await?;
        for task_id in tasks {
            if let Err(error) = Box::pin(self.advance_integration_recovery(&task_id)).await {
                tracing::warn!(%task_id,%error,"integration recovery remains durable for its next authorized tick");
            }
        }
        Ok(())
    }

    async fn advance_integration_recovery(&self, task_id: &str) -> Result<()> {
        let coordination = self.require_coordination(task_id).await?;
        // Queue all exact conflicts durably, but advance only one plan/work
        // chain. The UI can show the remaining conflicts as team-owned waits.
        let candidates=sqlx::query("SELECT i.id,i.work_unit_id,i.execution_id,u.version,u.title,u.role FROM work_unit_integration i JOIN work_unit u ON u.id=i.work_unit_id
            WHERE i.task_id=? AND i.outcome='conflict' AND u.status='completed'
            AND NOT EXISTS(SELECT 1 FROM work_unit_integration s WHERE s.work_unit_id=u.id AND s.outcome='success')
            AND NOT EXISTS(SELECT 1 FROM work_unit_integration_recovery r WHERE r.source_work_unit_id=u.id AND r.source_work_unit_version=u.version AND r.authorization_version=?)
            ORDER BY i.created_at,i.id LIMIT 64")
            .bind(task_id).bind(coordination.authorization_version).fetch_all(self.db.pool()).await?;
        for candidate in candidates {
            let known:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM work_unit_integration_recovery WHERE source_work_unit_id=? AND source_work_unit_version=? AND authorization_version=?)")
                .bind(candidate.try_get::<String,_>("work_unit_id")?).bind(candidate.try_get::<i64,_>("version")?).bind(coordination.authorization_version).fetch_one(self.db.pool()).await?;
            if !known {
                if let Err(error) = self
                    .queue_integration_recovery(task_id, &coordination, &candidate)
                    .await
                {
                    tracing::warn!(%task_id,%error,"one integration source lacks exact recovery pins; independent recoveries remain eligible");
                }
            }
        }
        // Review waits cannot occupy the reconciliation lane: passing full
        // coverage may need another queued P1 recovery in this repository.
        let reviews: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM work_unit_integration_recovery WHERE task_id=? AND state IN ('reviewing','finalizing') ORDER BY created_at,id LIMIT 64",
        )
        .bind(task_id)
        .fetch_all(self.db.pool())
        .await?;
        for review in reviews {
            if let Err(error) = Box::pin(self.advance_recovery_row(&review, &coordination)).await {
                self.recovery_progress(
                    &review,
                    "blocked",
                    &error.to_string().chars().take(4000).collect::<String>(),
                )
                .await?;
            }
        }
        let id:Option<String>=sqlx::query_scalar("SELECT r.id FROM work_unit_integration_recovery r WHERE r.task_id=? AND r.state NOT IN ('resolved','superseded','reviewing','finalizing')
            AND NOT EXISTS(SELECT 1 FROM work_unit_integration i WHERE i.work_unit_id=r.recovery_work_unit_id AND i.outcome='conflict'
                AND NOT EXISTS(SELECT 1 FROM work_unit_integration s WHERE s.work_unit_id=i.work_unit_id AND s.outcome='success'))
            ORDER BY EXISTS(SELECT 1 FROM work_unit_integration_recovery parent WHERE parent.recovery_work_unit_id=r.source_work_unit_id) DESC,r.created_at,r.id LIMIT 1")
            .bind(task_id).fetch_optional(self.db.pool()).await?;
        let Some(id) = id else {
            return Ok(());
        };
        let result = Box::pin(self.advance_recovery_row(&id, &coordination)).await;
        if let Err(error) = result.as_ref() {
            self.recovery_progress(
                &id,
                "blocked",
                &error.to_string().chars().take(4000).collect::<String>(),
            )
            .await?;
        }
        result
    }

    async fn queue_integration_recovery(
        &self,
        task_id: &str,
        coordination: &TaskCoordination,
        candidate: &sqlx::sqlite::SqliteRow,
    ) -> Result<String> {
        let integration_id: String = candidate.try_get("id")?;
        let unit_id: String = candidate.try_get("work_unit_id")?;
        let execution_id: String = candidate.try_get("execution_id")?;
        let rows =
            WorkUnitRepositoryIntegrationRepo::list_by_work_unit(&*self.db, &unit_id).await?;
        let mut sources: Vec<RecoverySource> = rows
            .into_iter()
            .filter(|r| r.work_unit_integration_id == integration_id)
            .map(|r| RecoverySource {
                repo_id: r.repo_id,
                source_sha: r.source_sha,
                target_workspace_id: r.target_workspace_id,
            })
            .collect();
        // Later repositories of a partial batch may have no child receipt.
        // Use each immutable result's explicit repository and its one
        // canonical integration Workspace, never a latest Execution.
        let results = ExecutionRepo::list_repository_results(&*self.db, &execution_id).await?;
        let targets = WorkspaceRepo::list_integrations_by_task(&*self.db, task_id).await?;
        for result in &results {
            if sources
                .iter()
                .any(|source| source.repo_id == result.repo_id)
            {
                continue;
            }
            let matching: Vec<_> = targets
                .iter()
                .filter(|target| target.repo_id == result.repo_id)
                .collect();
            let [target] = matching.as_slice() else {
                return Err(invalid_plan("integration recovery requires one exact canonical target Workspace per result repository"));
            };
            sources.push(RecoverySource {
                repo_id: result.repo_id.clone(),
                source_sha: result
                    .after_sha
                    .clone()
                    .ok_or_else(|| invalid_plan("integration recovery result commit missing"))?,
                target_workspace_id: target.id.clone(),
            });
        }
        if sources.is_empty() || (!results.is_empty() && results.len() != sources.len()) {
            return Err(invalid_plan("integration recovery requires exact source/target pins for every result repository"));
        }
        let sources_json = canonical_json(&sources)?;
        let title: String = candidate.try_get("title")?;
        let role: String = candidate.try_get("role")?;
        let brief=CoordinationBrief{
                objective:format!("Recover integration of completed work: {title}"),
                constraints:Some(format!("This is technical reconciliation within the existing Task authorization. Preserve the completed result and all later Task changes. Create exactly ONE repository WorkUnit using existing role {role:?}, an explicitly eligible Agent, and exactly the pinned repository IDs. No scope/role/member/permission changes, no external actions, no merge to the default branch. The worker must merge EACH exact original source SHA into its own isolated WorkUnit branch, resolve conflicts and commit a result retaining that SHA in ancestry; never modify the original source or Task integration workspace. Do not depend on the original WorkUnit (its integration is the blocked prerequisite). Keep the original P1 decisions; do not ask them again. Plan a review checkpoint after the recovery WorkUnit; Forge independently reviews the integrated range before finalizing the original result. Exact integration: {integration_id}; original WorkUnit: {unit_id}; original result Execution: {execution_id}; source pins: {sources_json}")),
                acceptance_criteria:vec!["Every original source commit remains in the recovery result ancestry; conflicts and later changes are reconciled and tested.".to_owned(),"Independent review of the exact integrated head passes; no verdict, authority or external action is approved by the coordinator.".to_owned()],
                context:Some(json!({"integration_recovery_id":integration_id,"original_work_unit_id":unit_id,"original_role":role,"sources":sources}).to_string()),
            };
        let id = new_uuid_v4();
        let now = now_rfc3339();
        sqlx::query("INSERT INTO work_unit_integration_recovery(id,task_id,integration_id,source_work_unit_id,source_execution_id,source_work_unit_version,sources_json,authorization_version,team_digest,envelope_digest,brief_json,state,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,'queued',?,?) ON CONFLICT DO NOTHING")
                .bind(&id).bind(task_id).bind(&integration_id).bind(&unit_id).bind(execution_id).bind(candidate.try_get::<i64,_>("version")?).bind(sources_json)
                .bind(coordination.authorization_version).bind(&coordination.team_digest).bind(&coordination.envelope_digest).bind(canonical_json(&brief)?).bind(&now).bind(&now).execute(self.db.pool()).await?;
        Ok(sqlx::query_scalar(
                "SELECT id FROM work_unit_integration_recovery WHERE source_work_unit_id=? AND authorization_version=?",
            )
            .bind(unit_id).bind(coordination.authorization_version)
            .fetch_one(self.db.pool())
            .await?)
    }

    async fn recovery_progress(&self, id: &str, state: &str, detail: &str) -> Result<()> {
        let row=sqlx::query("UPDATE work_unit_integration_recovery SET state=?,detail=?,updated_at=? WHERE id=? AND state NOT IN ('resolved','superseded') AND (state!=? OR detail IS NOT ?) RETURNING task_id,source_work_unit_id,recovery_work_unit_id,updated_at")
            .bind(state).bind(detail).bind(now_rfc3339()).bind(id).bind(state).bind(detail).fetch_optional(self.db.pool()).await?;
        if let Some(row) = row {
            let task_id: String = row.try_get("task_id")?;
            let updated_at: String = row.try_get("updated_at")?;
            let work_unit_id = row
                .try_get::<Option<String>, _>("recovery_work_unit_id")?
                .unwrap_or(row.try_get("source_work_unit_id")?);
            let mut event=self.event("task.coordination_integration_recovery_changed","work_unit_integration_recovery",id,"system",None,&task_id,json!({"task_id":task_id,"recovery_id":id,"work_unit_id":work_unit_id,"state":state}),&updated_at);
            event.dedupe_key = Some(format!("integration-recovery:{id}:{state}:{updated_at}"));
            self.domain_events.append(event).await?;
        }
        Ok(())
    }

    async fn advance_recovery_row(&self, id: &str, coordination: &TaskCoordination) -> Result<()> {
        let row = sqlx::query("SELECT * FROM work_unit_integration_recovery WHERE id=?")
            .bind(id)
            .fetch_one(self.db.pool())
            .await?;
        if row.try_get::<i64, _>("authorization_version")? != coordination.authorization_version
            || row.try_get::<String, _>("team_digest")? != coordination.team_digest
            || row.try_get::<String, _>("envelope_digest")? != coordination.envelope_digest
        {
            return self.recovery_progress(id,"blocked","Recovery authorization changed; inspect the exact plan before continuing under the new team or envelope.").await;
        }
        let task_id: String = row.try_get("task_id")?;
        let user = coordination
            .requested_by
            .as_deref()
            .ok_or_else(|| invalid_plan("integration recovery has no current Human authorizer"))?;
        let task = TaskRepo::get_by_id(&*self.db, &task_id, false)
            .await?
            .ok_or_else(|| invalid_plan("recovery Task missing"))?;
        let request = if let Some(request_id) = row.try_get::<Option<String>, _>("request_id")? {
            TaskCoordinationRepo::get_task_coordination_request(&*self.db, &request_id)
                .await?
                .ok_or_else(|| invalid_plan("recovery request missing"))?
        } else {
            let busy:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM task_coordination_request WHERE task_id=? AND state IN ('requested','running') AND idempotency_key!=? AND authorization_version=?)")
                .bind(&task_id).bind(format!("integration-recovery-plan:{id}")).bind(coordination.authorization_version).fetch_one(self.db.pool()).await?;
            if busy {
                return Ok(());
            }
            let brief = serde_json::from_str(&row.try_get::<String, _>("brief_json")?)
                .map_err(|_| invalid_plan("invalid recovery brief"))?;
            let key = format!("integration-recovery-plan:{id}");
            let request = if let Some(existing) =
                TaskCoordinationRepo::get_task_coordination_request_by_key(
                    &*self.db, &task_id, &key,
                )
                .await?
            {
                existing
            } else {
                self.request_turn(
                    &task_id,
                    user,
                    TurnRequestInput {
                        expected_task_version: task.version,
                        expected_coordination_version: coordination.authorization_version,
                        brief,
                        idempotency_key: key,
                    },
                )
                .await?
                .0
            };
            sqlx::query("UPDATE work_unit_integration_recovery SET request_id=?,state='planning',updated_at=? WHERE id=? AND request_id IS NULL")
                .bind(&request.id).bind(now_rfc3339()).bind(id).execute(self.db.pool()).await?;
            request
        };
        if matches!(
            request.state,
            TaskCoordinationRequestState::Failed
                | TaskCoordinationRequestState::Uncertain
                | TaskCoordinationRequestState::Cancelled
        ) {
            return self
                .recovery_progress(
                    id,
                    "blocked",
                    request
                        .failure_message
                        .as_deref()
                        .unwrap_or("Coordinator recovery request needs attention"),
                )
                .await;
        }
        let plan = match request.plan_artifact_id.as_deref() {
            Some(artifact_id) => {
                TaskCoordinationRepo::get_task_coordination_plan(&*self.db, artifact_id).await?
            }
            None => None,
        };
        let Some(plan) = plan else {
            return Ok(());
        };
        let materialization = TaskCoordinationRepo::get_task_coordination_materialization(
            &*self.db,
            &plan.artifact_id,
        )
        .await?;
        let Some(materialization) = materialization else {
            return Ok(());
        };
        let ids: Vec<String> = serde_json::from_str(&materialization.work_unit_ids_json)
            .map_err(|_| invalid_plan("invalid recovery materialization"))?;
        let [unit_id] = ids.as_slice() else {
            return Err(invalid_plan(
                "recovery plan must materialize exactly one WorkUnit",
            ));
        };
        sqlx::query("UPDATE work_unit_integration_recovery SET recovery_work_unit_id=?,updated_at=? WHERE id=? AND recovery_work_unit_id IS NULL")
            .bind(unit_id).bind(now_rfc3339()).bind(id).execute(self.db.pool()).await?;
        let unit = WorkUnitRepo::get_by_id(&*self.db, unit_id)
            .await?
            .ok_or_else(|| invalid_plan("recovery WorkUnit missing"))?;
        if unit.status == WorkUnitStatus::Cancelled {
            return self.recovery_progress(id,"blocked","The recovery WorkUnit was explicitly cancelled; no automatic resurrection is permitted.").await;
        }
        if unit.status != WorkUnitStatus::Completed {
            return self.recovery_progress(id,"working","The orchestrator delegated isolated conflict reconciliation to the selected Agent.").await;
        }
        let integrations = WorkUnitRepo::list_integrations(&*self.db, unit_id).await?;
        if !integrations
            .iter()
            .any(|i| i.outcome == WorkUnitIntegrationOutcome::Success)
        {
            if integrations.iter().any(|i| {
                matches!(
                    i.outcome,
                    WorkUnitIntegrationOutcome::Failed | WorkUnitIntegrationOutcome::Rejected
                )
            }) {
                return self.recovery_progress(id,"blocked","The recovery integration failed or was rejected; inspect its exact operational failure before continuing.").await;
            }
            return self
                .recovery_progress(
                    id,
                    "integrating",
                    "The recovery result is complete; Forge is integrating its exact result.",
                )
                .await;
        }
        // A waiting review is a durable evidence wait, not a reason to run
        // the complete Git/coverage graph on every five-second fallback tick.
        if row.try_get::<String, _>("state")? == "reviewing" {
            if let Some(text) = row.try_get::<Option<String>, _>("last_review_observation_json")? {
                if let Ok(observation) = serde_json::from_str::<serde_json::Value>(&text) {
                    if let (Some(workspace_id), Some(repo_id)) = (
                        observation["workspace_id"].as_str(),
                        observation["repo_id"].as_str(),
                    ) {
                        if let Some(workspace) =
                            WorkspaceRepo::get_by_id(&*self.db, workspace_id).await?
                        {
                            let head = git::get_current_sha(std::path::Path::new(
                                &workspace.worktree_path,
                            ))
                            .await?;
                            let revision:Option<i64>=sqlx::query_scalar("SELECT revision FROM task_review_coverage_state WHERE task_id=? AND repo_id=?").bind(&task_id).bind(repo_id).fetch_optional(self.db.pool()).await?;
                            if let Some(policy) = ReviewPolicyRepo::get_current_task_review_policy(
                                &*self.db, &task_id,
                            )
                            .await?
                            {
                                if observation["head"].as_str() == Some(head.as_str())
                                    && observation["coverage_revision"].as_i64() == revision
                                    && observation["policy_digest"].as_str()
                                        == Some(policy.digest.as_str())
                                    && observation["policy_revision"].as_i64()
                                        == Some(policy.revision)
                                {
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
            }
        }
        let sources: Vec<RecoverySource> =
            serde_json::from_str(&row.try_get::<String, _>("sources_json")?)
                .map_err(|_| invalid_plan("invalid recovery sources"))?;
        let coverage =
            ReviewCoverageService::new(Arc::clone(&self.db), self.workspace_root.clone());
        let mut targets = Vec::new();
        for source in sources {
            let workspace = WorkspaceRepo::get_by_id(&*self.db, &source.target_workspace_id)
                .await?
                .ok_or_else(|| invalid_plan("integration target missing"))?;
            let head = git::get_current_sha(std::path::Path::new(&workspace.worktree_path)).await?;
            if !recovery_is_ancestor(
                std::path::Path::new(&workspace.worktree_path),
                &source.source_sha,
                &head,
            )
            .await?
            {
                return self
                    .recovery_progress(
                        id,
                        "blocked",
                        "The integrated recovery does not retain the exact original source commit.",
                    )
                    .await;
            }
            let policy = ReviewPolicyRepo::get_current_task_review_policy(&*self.db, &task_id)
                .await?
                .ok_or_else(|| {
                    invalid_plan(
                        "integration recovery requires an independent commit-range review policy",
                    )
                })?;
            let reviewed = coverage
                .compute(&task_id, &source.repo_id, Some(&head))
                .await?;
            if reviewed.status != ReviewCoverageStatus::Satisfied {
                let observation = json!({"repo_id":source.repo_id,"workspace_id":source.target_workspace_id,"head":head,"coverage_revision":reviewed.revision,"policy_digest":policy.digest,"policy_revision":policy.revision});
                sqlx::query("UPDATE work_unit_integration_recovery SET last_review_observation_json=? WHERE id=? AND state NOT IN ('resolved','superseded')")
                    .bind(observation.to_string()).bind(id).execute(self.db.pool()).await?;
                return self.recovery_progress(id,"reviewing","Waiting for independent passing coverage of the exact recovered integration head.").await;
            }
            targets.push(json!({"repo_id":source.repo_id,"workspace_id":source.target_workspace_id,"head":head,"policy_digest":policy.digest,"policy_revision":policy.revision,"coverage_revision":reviewed.revision}));
        }
        sqlx::query("UPDATE work_unit_integration_recovery SET state='finalizing',verified_targets_json=?,updated_at=? WHERE id=? AND state NOT IN ('resolved','superseded')")
            .bind(serde_json::to_string(&targets).map_err(|_|invalid_plan("invalid recovered targets"))?).bind(now_rfc3339()).bind(id).execute(self.db.pool()).await?;
        let Some(work_units) = self.work_unit_service.as_ref() else {
            return Ok(());
        };
        // This is an ordinary serialized integration, now an unchanged merge:
        // ancestry is already materialized and independently reviewed. The new
        // reserved-key SQL guard rechecks current authority and exact target.
        let batch = work_units
            .integrate(
                CollaborationActorSource::Human(user.to_owned()),
                &row.try_get::<String, _>("source_work_unit_id")?,
                &row.try_get::<String, _>("source_execution_id")?,
                &format!("integration-recovery-settle:{id}"),
            )
            .await?;
        if batch
            .items
            .iter()
            .all(|r| matches!(r.outcome.as_str(), "success" | "unchanged"))
        {
            self.recovery_progress(id,"resolved","Original result integrated through independently reviewed conflict reconciliation; failed receipts remain historical.").await?;
        }
        Ok(())
    }

    pub(super) async fn validate_integration_recovery_plan(
        &self,
        request: &TaskCoordinationRequest,
        plan: &WorkUnitPlan,
    ) -> Result<()> {
        if !request
            .idempotency_key
            .starts_with("integration-recovery-plan:")
        {
            return Ok(());
        }
        let row=sqlx::query("SELECT r.sources_json,u.role FROM work_unit_integration_recovery r JOIN work_unit u ON u.id=r.source_work_unit_id WHERE r.task_id=? AND ?='integration-recovery-plan:'||r.id")
            .bind(&request.task_id).bind(&request.idempotency_key).fetch_one(self.db.pool()).await?;
        let sources: Vec<RecoverySource> =
            serde_json::from_str(&row.try_get::<String, _>("sources_json")?)
                .map_err(|_| invalid_plan("invalid recovery source pins"))?;
        let [unit] = plan.work_units.as_slice() else {
            return Err(invalid_plan(
                "integration recovery requires exactly one bounded repository WorkUnit",
            ));
        };
        let expected: BTreeMap<_, _> = sources
            .iter()
            .map(|s| (s.repo_id.as_str(), s.source_sha.as_str()))
            .collect();
        let selected: HashSet<_> = unit.repository_ids.iter().map(String::as_str).collect();
        if !unit.requires_integration
            || unit.role != row.try_get::<String, _>("role")?
            || !matches!(unit.assigned_actor, Some(ApiActorRef::Agent(_)))
            || unit.parent_key.is_some()
            || !unit.depends_on.is_empty()
            || unit.review_subject_key.is_some()
            || selected.len() != expected.len()
            || !expected.keys().all(|id| selected.contains(id))
            || plan.repository_set.is_some()
            || plan.delivery.is_some()
            || plan.review_checkpoints.len() != 1
        {
            return Err(invalid_plan("integration recovery must retain exact repository/role scope, an eligible Agent, no blocked prerequisite, and an independent range-review checkpoint"));
        }
        let instructions = unit.execution_instructions.as_deref().unwrap_or_default();
        if !sources.iter().all(|s| instructions.contains(&s.source_sha)) {
            return Err(invalid_plan("recovery execution instructions must pin every original source SHA and preserve its ancestry"));
        }
        Ok(())
    }
}

pub(crate) async fn recovery_is_ancestor(
    path: &std::path::Path,
    source: &str,
    head: &str,
) -> Result<bool> {
    Ok(git::is_ancestor(path, source, head).await?)
}
