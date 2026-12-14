use super::*;

impl WorkUnitService {
    /// A recovery may reconcile content, but cannot silently drop the original
    /// result. Validate every original source against the exact completed result
    /// before ordinary integration is admitted or Git can affect the Task.
    pub(super) async fn verify_integration_recovery_result(
        &self,
        unit_id: &str,
        execution_id: &str,
    ) -> Result<()> {
        let sources: Option<String> = sqlx::query_scalar(
            "SELECT r.sources_json FROM work_unit_integration_recovery r
             JOIN task_coordination_request request ON request.id=r.request_id
             JOIN task_coordination_materialization m ON m.plan_artifact_id=request.plan_artifact_id
             JOIN json_each(m.work_unit_ids_json) unit ON unit.value=?
             WHERE r.task_id=request.task_id",
        )
        .bind(unit_id)
        .fetch_optional(self.db.pool())
        .await?;
        let Some(sources) = sources else {
            return Ok(());
        };
        let sources: Vec<serde_json::Value> = serde_json::from_str(&sources)
            .map_err(|_| invalid("invalid integration recovery pins"))?;
        let results = ExecutionRepo::list_repository_results(&*self.db, execution_id).await?;
        for source in sources {
            let repo = source["repo_id"]
                .as_str()
                .ok_or_else(|| invalid("recovery repository missing"))?;
            let sha = source["source_sha"]
                .as_str()
                .ok_or_else(|| invalid("recovery commit missing"))?;
            let result = results
                .iter()
                .find(|r| r.repo_id == repo)
                .ok_or_else(|| invalid("recovery result lacks an exact repository result"))?;
            let workspace = WorkspaceRepo::get_by_id(&*self.db, &result.workspace_id)
                .await?
                .ok_or_else(|| invalid("recovery result Workspace missing"))?;
            let head = result
                .after_sha
                .as_deref()
                .ok_or_else(|| invalid("recovery result commit missing"))?;
            if !git::is_ancestor(Path::new(&workspace.worktree_path), sha, head).await? {
                return Err(invalid(
                    "integration recovery result must retain every original source SHA in ancestry",
                ));
            }
        }
        Ok(())
    }
}
