//! A crash between terminal parent and receipt writes cannot manufacture PASS.
use super::*;

#[tokio::test]
async fn terminal_parent_never_becomes_a_successful_automatic_receipt() {
    for outcome in [
        db::WorkUnitIntegrationOutcome::Failed,
        db::WorkUnitIntegrationOutcome::Conflict,
    ] {
        let fixture = seed_auto_fixture(true).await;
        let admission = fixture
            .service
            .auto_integration_admission(&fixture.unit_id)
            .await
            .expect("source preflight")
            .expect("authorized result");
        let now = now_rfc3339();
        let target = WorkspaceRepo::create(
            &*fixture.db,
            CreateWorkspace {
                id: new_uuid_v4(),
                task_id: fixture.task_id.clone(),
                repo_id: fixture.repo_id.clone(),
                worktree_path: fixture._repo_dir.path().to_string_lossy().into_owned(),
                branch: format!("target-{outcome}"),
                status: WorkspaceStatus::Ready,
                before_sha: Some("base-sha".to_owned()),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        )
        .await
        .expect("exact target Workspace");
        let mut input = integration_input_for(&fixture, &admission.idempotency_key, &now);
        input.target_workspace_id = target.id;
        input.target_branch = target.branch;
        let mut event = integration_event_for(&fixture, &now);
        event.entity_id = input.id.clone();
        let admitted = WorkUnitRepo::begin_automatic_integration(
            &*fixture.db,
            input,
            admission.clone(),
            event,
        )
        .await
        .expect("parent and running receipt");
        let mut event = integration_event_for(&fixture, &now);
        event.event_type = if outcome == db::WorkUnitIntegrationOutcome::Conflict {
            "work_unit.integration_conflicted"
        } else {
            "work_unit.integration_failed"
        }
        .to_owned();
        event.entity_id = admitted.integration.record.id.clone();
        WorkUnitRepo::record_integration(
            &*fixture.db,
            db::RecordWorkUnitIntegration {
                id: admitted.integration.record.id.clone(),
                expected_version: admitted.integration.record.version,
                outcome,
                target_after_sha: None,
                conflict_metadata_json: Some("{\"kind\":\"crash_recovery\"}".to_owned()),
                finished_at: now.clone(),
                updated_at: now.clone(),
            },
            event,
        )
        .await
        .expect("terminal parent before the receipt write");

        // The atomic database invariant must reject a success even when an
        // observer has an empty/previously successful child list in memory.
        assert!(
            WorkUnitRepo::finish_auto_integration_receipt(
                &*fixture.db,
                db::FinishWorkUnitAutoIntegration {
                    task_id: fixture.task_id.clone(),
                    idempotency_key: admission.idempotency_key.clone(),
                    state: db::WorkUnitAutoIntegrationState::Succeeded,
                    failure_code: None,
                    failure_message: None,
                    finished_at: now.clone(),
                },
            )
            .await
            .is_err(),
            "a non-success parent cannot produce a success receipt"
        );
        assert!(!fixture
            .service
            .continue_automatic_integration(&fixture.unit_id)
            .await
            .expect("recover the parent's durable terminal outcome"));
        let receipt = WorkUnitRepo::get_auto_integration_receipt_by_key(
            &*fixture.db,
            &fixture.task_id,
            &admission.idempotency_key,
        )
        .await
        .expect("receipt loads")
        .expect("receipt retained");
        assert_eq!(
            receipt.state,
            if outcome == db::WorkUnitIntegrationOutcome::Conflict {
                db::WorkUnitAutoIntegrationState::Conflict
            } else {
                db::WorkUnitAutoIntegrationState::Failed
            }
        );
        assert_eq!(
            WorkUnitRepo::list_integrations(&*fixture.db, &fixture.unit_id)
                .await
                .expect("same parent")
                .len(),
            1
        );
    }
}
