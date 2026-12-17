use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use db::{
    new_uuid_v4, now_rfc3339, AgentRepo, AgentStatus, CreateAgent, CreateExecution, CreateProject,
    CreateRepo, CreateTask, DaemonRepo, DaemonStatus, ExecutionRepo, ExecutionStatus, ProjectRepo,
    RepoRepo, TaskRepo, UpdateAgent, UpsertDaemon, WorkMode,
};
use events::EventBus;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;

use super::{
    DaemonConnection, DaemonConnectionRegistry, DaemonExecutionEventHandler, ExecutionProvider,
    ServerExecutionEventSink, DAEMON_OUTBOUND_BUFFER,
};
use crate::ServiceError;

struct NoopHandler;

#[async_trait]
impl DaemonExecutionEventHandler for NoopHandler {
    async fn handle_log(
        &self,
        _daemon_id: &str,
        _notification: api_types::ExecutionLogNotification,
    ) -> Result<(), ServiceError> {
        Ok(())
    }

    async fn handle_terminal(
        &self,
        _daemon_id: &str,
        _notification: api_types::ExecutionTerminalNotification,
    ) -> Result<(), ServiceError> {
        Ok(())
    }
}

fn make_registry() -> Arc<DaemonConnectionRegistry> {
    let event_bus = Arc::new(EventBus::new(16));
    let handler = Arc::new(NoopHandler) as Arc<dyn DaemonExecutionEventHandler>;
    Arc::new(DaemonConnectionRegistry::new(event_bus, handler))
}

async fn sqlite_db() -> Arc<db::SqliteDb> {
    let pool = db::create_sqlite_pool("sqlite::memory:")
        .await
        .expect("pool creates");
    db::run_migrations(&pool).await.expect("migrations run");
    Arc::new(db::SqliteDb::new(pool))
}

async fn seed_daemon(db: &db::SqliteDb, machine_id: &str) -> String {
    let now = now_rfc3339();
    let daemon_id = new_uuid_v4();
    DaemonRepo::upsert_by_machine_id(
        db,
        UpsertDaemon {
            id: daemon_id.clone(),
            machine_id: machine_id.to_owned(),
            hostname: "test-host".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            agent_version: None,
            labels_json: "{}".to_owned(),
            status: DaemonStatus::Online,
            registration_token_hash: None,
            owner_id: None,
            visibility: "global".to_owned(),
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("daemon creates");
    daemon_id
}

async fn seed_running_execution(
    db: &db::SqliteDb,
    owner_daemon_id: &str,
) -> (String, db::Execution) {
    let now = now_rfc3339();
    let project_id = new_uuid_v4();
    let repo_id = new_uuid_v4();
    let task_id = new_uuid_v4();
    let agent_id = new_uuid_v4();

    ProjectRepo::create(
        db,
        CreateProject {
            id: project_id.clone(),
            name: "Execution Events".to_owned(),
            settings: "{}".to_owned(),
            primary_repo_id: None,
            owner_id: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("project creates");
    RepoRepo::create(
        db,
        CreateRepo {
            id: repo_id.clone(),
            project_id: project_id.clone(),
            name: "repo".to_owned(),
            remote_url: "file:///tmp/repo".to_owned(),
            local_path: None,
            work_mode: WorkMode::DirectMerge,
            default_branch: "main".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("repo creates");
    TaskRepo::create(
        db,
        CreateTask {
            repositories: Vec::new(),
            id: task_id.clone(),
            project_id,
            repo_id: Some(repo_id),
            parent_task_id: None,
            title: "Owned execution".to_owned(),
            description: None,
            lifecycle_state: db::TaskLifecycleState::Active,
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
    AgentRepo::create(
        db,
        CreateAgent {
            id: agent_id.clone(),
            name: "Owner Agent".to_owned(),
            description: None,
            executor_type: "shell".to_owned(),
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: "[]".to_owned(),
            config_json: "{}".to_owned(),
            credential_ref: None,
            daemon_id: Some(owner_daemon_id.to_owned()),
            max_concurrent_tasks: 1,
            heartbeat_interval_seconds: 30,
            max_missed_heartbeats: 3,
            status: AgentStatus::Busy,
            last_heartbeat_at: Some(now.clone()),
            is_default: false,
            paused: false,
            owner_id: None,
            visibility: "global".to_owned(),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .await
    .expect("agent creates");
    let execution = ExecutionRepo::create(
        db,
        CreateExecution {
            id: new_uuid_v4(),
            task_id,
            agent_id: Some(agent_id.clone()),
            actor_ref: None,
            harness_session_id: None,
            role: "coder".to_owned(),
            status: ExecutionStatus::Running,
            stop_reason: None,
            stopped_by: None,
            resume_policy: None,
            stopped_at: None,
            parent_execution_id: None,
            agent_message_id: None,
            last_activity_at: Some("1970-01-01T00:00:00Z".to_owned()),
            summary: None,
            logs_path: None,
            before_sha: None,
            after_sha: None,
            error: None,
            executor_config_snapshot_json: Some(
                json!({
                    "agent_id": agent_id,
                    "agent_daemon_id": owner_daemon_id,
                    "resolved_daemon_id": owner_daemon_id,
                    "executor_type": "shell",
                    "config": {}
                })
                .to_string(),
            ),
            workspace_id: None,
            created_at: now.clone(),
            updated_at: now,
        },
    )
    .await
    .expect("execution creates");

    (agent_id.clone(), execution)
}

fn execution_event_sink(
    db: Arc<db::SqliteDb>,
    event_bus: Arc<EventBus>,
    workspace_root: std::path::PathBuf,
) -> Arc<ServerExecutionEventSink> {
    Arc::new(ServerExecutionEventSink::new(db, event_bus, workspace_root))
}

#[derive(Debug, Deserialize)]
struct TestResponse {
    message: String,
}

#[tokio::test]
async fn daemon_transport_registry_happy_path_completes_typed_response() {
    let registry = make_registry();
    let (connection, mut outbound) = DaemonConnection::new("daemon-1".to_owned());
    registry.register("daemon-1".to_owned(), connection);

    let dispatcher = registry.clone();
    let handle = tokio::spawn(async move {
        let frame = outbound.recv().await.expect("request frame sent");
        let api_types::DaemonFrame::Request { id, method, params } = frame else {
            panic!("expected request frame");
        };
        assert_eq!(method, "test.echo");
        assert_eq!(params["name"], "forge");
        dispatcher.dispatch_incoming(
            "daemon-1",
            api_types::DaemonFrame::Response {
                id,
                result: json!({ "message": "ok" }),
            },
        );
    });

    let result: TestResponse = registry
        .send_request("daemon-1", "test.echo", json!({ "name": "forge" }), 1)
        .await
        .expect("daemon request succeeds");

    assert_eq!(result.message, "ok");
    handle.await.expect("dispatcher task joins");
}

#[tokio::test]
async fn remote_resume_requires_protocol_feature_and_dispatches_exact_session() {
    let registry = make_registry();
    let (connection, mut outbound) = DaemonConnection::new("daemon-1".to_owned());
    registry.register("daemon-1".to_owned(), connection);
    let dispatcher = registry.clone();
    let handle = tokio::spawn(async move {
        let api_types::DaemonFrame::Request {
            id: capability_id,
            method,
            ..
        } = outbound.recv().await.expect("capability request sent")
        else {
            panic!("expected capability request");
        };
        assert_eq!(method, api_types::METHOD_PROTOCOL_CAPABILITIES);
        dispatcher.dispatch_incoming(
            "daemon-1",
            api_types::DaemonFrame::Response {
                id: capability_id,
                result: json!({
                    "schema_version": 1,
                    "features": [api_types::DAEMON_PROTOCOL_FEATURE_GENERIC_HARNESS_INVOCATION_V1]
                }),
            },
        );

        let api_types::DaemonFrame::Request {
            id: start_id,
            method,
            params,
        } = outbound.recv().await.expect("execution request sent")
        else {
            panic!("expected execution request");
        };
        assert_eq!(method, api_types::METHOD_EXECUTION_START);
        assert_eq!(
            params["invocation"],
            json!({"type":"resume", "external_session_id":"session-exact-7"})
        );
        dispatcher.dispatch_incoming(
            "daemon-1",
            api_types::DaemonFrame::Response {
                id: start_id,
                result: json!({"execution_id":"execution-1", "accepted":true}),
            },
        );
    });

    let provider = super::RemoteExecutionProvider::new(registry, "daemon-1".to_owned());
    let result = provider
        .start(api_types::ExecutionStartParams {
            task_id: "task-1".to_owned(),
            execution_id: "execution-1".to_owned(),
            role: "worker".to_owned(),
            task_role_capabilities: vec![],
            review_read_paths: Vec::new(),
            workspace_path: "/work".to_owned(),
            executor_type: "codex".to_owned(),
            executor_config: json!({"executor_type":"codex","config":{}}),
            prompt: json!({"description":"resume"}),
            invocation: api_types::HarnessInvocation::Resume {
                external_session_id: "session-exact-7".to_owned(),
            },
            availability_probe: false,
            max_turns: None,
        })
        .await
        .expect("supported Resume dispatches");
    assert!(result.accepted);
    handle.await.expect("daemon exchange joins");
}

#[tokio::test]
async fn execution_start_after_same_daemon_reconnect_uses_current_generation() {
    let registry = make_registry();
    let (connection_a, mut outbound_a) = DaemonConnection::new("daemon-1".to_owned());
    let connection_a_id = connection_a.id();
    registry.register("daemon-1".to_owned(), connection_a);

    // Execution admission has frozen daemon-1. Its socket reconnects before
    // Start, so the request must use the current generation of that same host.
    let (connection_b, mut outbound_b) = DaemonConnection::new("daemon-1".to_owned());
    assert_ne!(connection_a_id, connection_b.id());
    registry.register("daemon-1".to_owned(), connection_b);

    let dispatcher = registry.clone();
    let responder = tokio::spawn(async move {
        let api_types::DaemonFrame::Request {
            id: capabilities_id,
            method,
            ..
        } = outbound_b
            .recv()
            .await
            .expect("replacement receives protocol negotiation")
        else {
            panic!("expected protocol request on current generation");
        };
        assert_eq!(method, api_types::METHOD_PROTOCOL_CAPABILITIES);
        dispatcher.dispatch_incoming(
            "daemon-1",
            api_types::DaemonFrame::Response {
                id: capabilities_id,
                result: json!({
                    "schema_version": 1,
                    "features": [api_types::DAEMON_PROTOCOL_FEATURE_GENERIC_HARNESS_INVOCATION_V1]
                }),
            },
        );

        let api_types::DaemonFrame::Request {
            id: start_id,
            method,
            params,
        } = outbound_b
            .recv()
            .await
            .expect("replacement receives Execution Start")
        else {
            panic!("expected Start request on current generation");
        };
        assert_eq!(method, api_types::METHOD_EXECUTION_START);
        assert_eq!(params["execution_id"], "execution-after-reconnect");
        dispatcher.dispatch_incoming(
            "daemon-1",
            api_types::DaemonFrame::Response {
                id: start_id,
                result: json!({"execution_id":"execution-after-reconnect", "accepted":true}),
            },
        );
    });

    let provider = super::RemoteExecutionProvider::new(registry, "daemon-1".to_owned());
    let result = provider
        .start(api_types::ExecutionStartParams {
            task_id: "task-1".to_owned(),
            execution_id: "execution-after-reconnect".to_owned(),
            role: "worker".to_owned(),
            task_role_capabilities: vec![],
            review_read_paths: Vec::new(),
            workspace_path: "/work".to_owned(),
            executor_type: "codex".to_owned(),
            executor_config: json!({"executor_type":"codex","config":{}}),
            prompt: json!({"description":"start after same-host reconnect"}),
            invocation: api_types::HarnessInvocation::Start,
            availability_probe: false,
            max_turns: None,
        })
        .await
        .expect("Start reaches the current generation for frozen daemon-1");
    assert!(result.accepted);
    assert!(
        outbound_a.try_recv().is_err(),
        "old generation stays unused"
    );
    responder.await.expect("replacement responder joins");
}

#[tokio::test]
async fn remote_dispatch_does_not_cross_daemon_connection_generation() {
    let registry = make_registry();
    let (connection_a, mut outbound_a) = DaemonConnection::new("daemon-1".to_owned());
    let connection_a_id = connection_a.id();
    registry.register("daemon-1".to_owned(), connection_a);
    let provider = super::RemoteExecutionProvider::new(registry.clone(), "daemon-1".to_owned());
    let start = tokio::spawn(async move {
        provider
            .start(api_types::ExecutionStartParams {
                task_id: "task-1".to_owned(),
                execution_id: "execution-generation-change".to_owned(),
                role: "worker".to_owned(),
                task_role_capabilities: vec![],
                review_read_paths: Vec::new(),
                workspace_path: "/work".to_owned(),
                executor_type: "codex".to_owned(),
                executor_config: json!({"executor_type":"codex","config":{}}),
                prompt: json!({"description":"resume"}),
                invocation: api_types::HarnessInvocation::Resume {
                    external_session_id: "session-exact-7".to_owned(),
                },
                availability_probe: false,
                max_turns: None,
            })
            .await
    });

    let api_types::DaemonFrame::Request {
        id: capabilities_request_id,
        method,
        ..
    } = outbound_a
        .recv()
        .await
        .expect("connection A receives protocol negotiation")
    else {
        panic!("expected protocol request on connection A");
    };
    assert_eq!(method, api_types::METHOD_PROTOCOL_CAPABILITIES);
    registry.dispatch_incoming(
        "daemon-1",
        api_types::DaemonFrame::Response {
            id: capabilities_request_id,
            result: json!({
                "schema_version": 1,
                "features": [api_types::DAEMON_PROTOCOL_FEATURE_GENERIC_HARNESS_INVOCATION_V1]
            }),
        },
    );

    let (connection_b, mut outbound_b) = DaemonConnection::new("daemon-1".to_owned());
    assert_ne!(connection_a_id, connection_b.id());
    registry.register("daemon-1".to_owned(), connection_b);

    let replacement_request =
        tokio::time::timeout(Duration::from_millis(40), outbound_b.recv()).await;
    let replacement_was_quiet = replacement_request.is_err();
    match replacement_request {
        Err(_) => {}
        Ok(Some(api_types::DaemonFrame::Request { id, method, .. })) => {
            assert_eq!(method, api_types::METHOD_EXECUTION_START);
            registry.dispatch_incoming(
                "daemon-1",
                api_types::DaemonFrame::Response {
                    id,
                    result: json!({
                        "execution_id":"execution-generation-change",
                        "accepted":true
                    }),
                },
            );
        }
        Ok(Some(frame)) => panic!("unexpected frame sent through replacement B: {frame:?}"),
        Ok(None) => panic!("replacement connection closed unexpectedly"),
    }

    let result = start.await.expect("remote start task joins");
    assert!(matches!(
        result,
        Err(ServiceError::DaemonUnavailable { daemon_id }) if daemon_id == "daemon-1"
    ));
    assert!(
        replacement_was_quiet,
        "execution.start must not be sent through replacement connection B"
    );
}

#[tokio::test]
async fn replacement_after_final_generation_check_cannot_dispatch_to_stale_connection() {
    let registry = make_registry();
    let (connection_a, mut outbound_a) = DaemonConnection::new("daemon-1".to_owned());
    for seq in 0..DAEMON_OUTBOUND_BUFFER - 1 {
        connection_a
            .outbound
            .try_send(api_types::DaemonFrame::Heartbeat { seq: seq as u64 })
            .expect("fill connection A before capability request");
    }
    registry.register("daemon-1".to_owned(), connection_a.clone());

    let provider = super::RemoteExecutionProvider::new(registry.clone(), "daemon-1".to_owned());
    let start = tokio::spawn(async move {
        provider
            .start(api_types::ExecutionStartParams {
                task_id: "task-1".to_owned(),
                execution_id: "execution-atomic-enqueue".to_owned(),
                role: "worker".to_owned(),
                task_role_capabilities: vec![],
                review_read_paths: Vec::new(),
                workspace_path: "/work".to_owned(),
                executor_type: "codex".to_owned(),
                executor_config: json!({"executor_type":"codex","config":{}}),
                prompt: json!({"description":"resume"}),
                invocation: api_types::HarnessInvocation::Resume {
                    external_session_id: "session-exact-7".to_owned(),
                },
                availability_probe: false,
                max_turns: None,
            })
            .await
    });

    for _ in 0..DAEMON_OUTBOUND_BUFFER - 1 {
        let api_types::DaemonFrame::Heartbeat { .. } = outbound_a
            .recv()
            .await
            .expect("prefilled heartbeat is present")
        else {
            panic!("expected queued heartbeat before protocol request");
        };
    }
    let api_types::DaemonFrame::Request {
        id: capabilities_request_id,
        method,
        ..
    } = outbound_a
        .recv()
        .await
        .expect("connection A receives protocol negotiation")
    else {
        panic!("expected protocol request on connection A");
    };
    assert_eq!(method, api_types::METHOD_PROTOCOL_CAPABILITIES);

    // Fill A after negotiation so execution.start can reach the outbound queue
    // boundary but cannot be enqueued until after the replacement below.
    for seq in 0..DAEMON_OUTBOUND_BUFFER {
        connection_a
            .outbound
            .try_send(api_types::DaemonFrame::Heartbeat { seq: seq as u64 })
            .expect("fill connection A after reading capability request");
    }
    registry.dispatch_incoming(
        "daemon-1",
        api_types::DaemonFrame::Response {
            id: capabilities_request_id,
            result: json!({
                "schema_version": 1,
                "features": [api_types::DAEMON_PROTOCOL_FEATURE_GENERIC_HARNESS_INVOCATION_V1]
            }),
        },
    );

    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if !connection_a
                .pending
                .lock()
                .expect("connection A pending lock")
                .is_empty()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("execution request reaches the queued-send boundary");

    // Replacing A while its send is blocked must prevent dispatch on both A
    // and B once channel capacity becomes available.
    let (connection_b, mut outbound_b) = DaemonConnection::new("daemon-1".to_owned());
    registry.register("daemon-1".to_owned(), connection_b);

    for _ in 0..DAEMON_OUTBOUND_BUFFER {
        let api_types::DaemonFrame::Heartbeat { .. } = outbound_a
            .recv()
            .await
            .expect("prefilled heartbeat is drained")
        else {
            panic!("stale connection A must not receive execution.start");
        };
    }

    let result = start.await.expect("remote start task joins");
    assert!(matches!(
        result,
        Err(ServiceError::DaemonUnavailable { daemon_id }) if daemon_id == "daemon-1"
    ));
    assert!(matches!(
        outbound_b.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));
}

#[tokio::test]
async fn new_server_start_rejects_pre_pr3_daemon_before_dispatch() {
    let registry = make_registry();
    let (connection, mut outbound) = DaemonConnection::new("daemon-legacy".to_owned());
    registry.register("daemon-legacy".to_owned(), connection);
    let dispatcher = registry.clone();
    let handle = tokio::spawn(async move {
        let api_types::DaemonFrame::Request { id, method, params } =
            outbound.recv().await.expect("protocol check is sent first")
        else {
            panic!("expected protocol request");
        };
        assert_eq!(method, api_types::METHOD_PROTOCOL_CAPABILITIES);
        assert!(params.is_object());
        dispatcher.dispatch_incoming(
            "daemon-legacy",
            api_types::DaemonFrame::Error {
                id: Some(id),
                error: api_types::DaemonErrorPayload {
                    code: api_types::UNSUPPORTED_METHOD.to_owned(),
                    message: "pre-PR3 daemon has no protocol capability endpoint".to_owned(),
                    details: None,
                },
            },
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(40), outbound.recv())
                .await
                .is_err(),
            "Start must not be sent without proven generic invocation support"
        );
    });

    let provider = super::RemoteExecutionProvider::new(registry, "daemon-legacy".to_owned());
    let result = provider
        .start(api_types::ExecutionStartParams {
            task_id: "task-1".to_owned(),
            execution_id: "execution-legacy-start".to_owned(),
            role: "coder".to_owned(),
            task_role_capabilities: vec![],
            review_read_paths: Vec::new(),
            workspace_path: "/work".to_owned(),
            executor_type: "codex".to_owned(),
            // A legacy provider session field could turn Start into a
            // continuation when an older daemon ignores `invocation`.
            executor_config: json!({"executor_type":"codex","config":{"resume_thread_id":"stale"}}),
            prompt: json!({"description":"fresh start"}),
            invocation: api_types::HarnessInvocation::Start,
            availability_probe: false,
            max_turns: None,
        })
        .await
        .expect_err("old daemon must be rejected before interpreting stale resume config");
    assert!(matches!(result, ServiceError::InvalidOperation { .. }));
    handle.await.expect("old daemon rejection joins");
}

#[tokio::test]
async fn remote_resume_rejects_old_or_unknown_daemon_protocol_before_dispatch() {
    for supported in [false, true] {
        let registry = make_registry();
        let (connection, mut outbound) = DaemonConnection::new("daemon-legacy".to_owned());
        registry.register("daemon-legacy".to_owned(), connection);
        let dispatcher = registry.clone();
        let handle = tokio::spawn(async move {
            let api_types::DaemonFrame::Request { id, method, .. } =
                outbound.recv().await.expect("protocol check sent")
            else {
                panic!("expected protocol request");
            };
            assert_eq!(method, api_types::METHOD_PROTOCOL_CAPABILITIES);
            if supported {
                dispatcher.dispatch_incoming(
                    "daemon-legacy",
                    api_types::DaemonFrame::Response {
                        id,
                        result: json!({"schema_version":1,"features":[]}),
                    },
                );
            } else {
                dispatcher.dispatch_incoming(
                    "daemon-legacy",
                    api_types::DaemonFrame::Error {
                        id: Some(id),
                        error: api_types::DaemonErrorPayload {
                            code: api_types::UNSUPPORTED_METHOD.to_owned(),
                            message: "unsupported protocol query".to_owned(),
                            details: None,
                        },
                    },
                );
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(40), outbound.recv())
                    .await
                    .is_err(),
                "Resume must not be sent without proven support"
            );
        });

        let provider = super::RemoteExecutionProvider::new(registry, "daemon-legacy".to_owned());
        let result = provider
            .start(api_types::ExecutionStartParams {
                task_id: "task-1".to_owned(),
                execution_id: "execution-1".to_owned(),
                role: "worker".to_owned(),
                task_role_capabilities: vec![],
                review_read_paths: Vec::new(),
                workspace_path: "/work".to_owned(),
                executor_type: "codex".to_owned(),
                executor_config: json!({"executor_type":"codex","config":{}}),
                prompt: json!({"description":"resume"}),
                invocation: api_types::HarnessInvocation::Resume {
                    external_session_id: "session-exact-7".to_owned(),
                },
                availability_probe: false,
                max_turns: None,
            })
            .await;
        assert!(matches!(result, Err(ServiceError::InvalidOperation { .. })));
        handle.await.expect("legacy protocol exchange joins");
    }
}

#[tokio::test]
async fn remote_reviewer_start_rejects_old_daemon_that_cannot_preserve_role() {
    let registry = make_registry();
    let (connection, mut outbound) = DaemonConnection::new("daemon-legacy".to_owned());
    registry.register("daemon-legacy".to_owned(), connection);
    let dispatcher = registry.clone();
    let handle = tokio::spawn(async move {
        let api_types::DaemonFrame::Request { id, method, .. } =
            outbound.recv().await.expect("protocol check sent")
        else {
            panic!("expected protocol request");
        };
        assert_eq!(method, api_types::METHOD_PROTOCOL_CAPABILITIES);
        dispatcher.dispatch_incoming(
            "daemon-legacy",
            api_types::DaemonFrame::Response {
                id,
                result: json!({
                    "schema_version":1,
                    "features":[api_types::DAEMON_PROTOCOL_FEATURE_GENERIC_HARNESS_INVOCATION_V1]
                }),
            },
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(40), outbound.recv())
                .await
                .is_err(),
            "reviewer Start must not be sent without role support"
        );
    });

    let provider = super::RemoteExecutionProvider::new(registry, "daemon-legacy".to_owned());
    let result = provider
        .start(api_types::ExecutionStartParams {
            task_id: "task-1".to_owned(),
            execution_id: "execution-review".to_owned(),
            role: "reviewer".to_owned(),
            task_role_capabilities: vec![api_types::TaskRoleCapability::FormalReview],
            review_read_paths: Vec::new(),
            workspace_path: "/work".to_owned(),
            executor_type: "shell".to_owned(),
            executor_config: json!({"executor_type":"shell","config":{}}),
            prompt: json!({"description":"review"}),
            invocation: api_types::HarnessInvocation::Start,
            availability_probe: false,
            max_turns: None,
        })
        .await;
    assert!(matches!(result, Err(ServiceError::InvalidOperation { .. })));
    handle.await.expect("legacy protocol exchange joins");
}

#[tokio::test]
async fn daemon_transport_registry_timeout_returns_daemon_timeout() {
    let registry = make_registry();
    let (connection, _outbound) = DaemonConnection::new("daemon-1".to_owned());
    registry.register("daemon-1".to_owned(), connection);

    let result: Result<TestResponse, ServiceError> = registry
        .send_request_with_timeout(
            "daemon-1",
            "test.timeout",
            json!({}),
            Duration::from_millis(50),
        )
        .await;

    assert!(matches!(
        result,
        Err(ServiceError::DaemonTimeout { daemon_id, method })
            if daemon_id == "daemon-1" && method == "test.timeout"
    ));
}

#[tokio::test]
async fn daemon_transport_registry_unknown_daemon_returns_unavailable() {
    let registry = make_registry();

    let result: Result<TestResponse, ServiceError> = registry
        .send_request("missing-daemon", "test.echo", json!({}), 1)
        .await;

    assert!(matches!(
        result,
        Err(ServiceError::DaemonUnavailable { daemon_id })
            if daemon_id == "missing-daemon"
    ));
}

#[test]
fn daemon_transport_register_returns_prior_connection_on_second_call() {
    let registry = make_registry();
    let (first, _first_outbound) = DaemonConnection::new("daemon-1".to_owned());
    let (second, _second_outbound) = DaemonConnection::new("daemon-1".to_owned());

    let first_prior = registry.register("daemon-1".to_owned(), first);
    assert!(first_prior.is_none());

    let second_prior = registry.register("daemon-1".to_owned(), second);
    let prior = second_prior.expect("second register returns prior connection");
    assert_eq!(prior.daemon_id, "daemon-1");
    assert!(registry.is_connected("daemon-1"));
}

fn register_daemon_connection(registry: &DaemonConnectionRegistry, daemon_id: &str) {
    let (connection, _outbound) = DaemonConnection::new(daemon_id.to_owned());
    registry.register(daemon_id.to_owned(), connection);
}

#[tokio::test]
async fn execution_log_from_non_owner_daemon_is_rejected() {
    let db = sqlite_db().await;
    let event_bus = Arc::new(EventBus::new(16));
    let workspace_root = std::env::temp_dir().join(format!(
        "forge-daemon-transport-events-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&workspace_root).expect("workspace root creates");
    let owner_daemon_id = seed_daemon(&db, "owner-machine").await;
    let other_daemon_id = seed_daemon(&db, "other-machine").await;
    let (_agent_id, execution) = seed_running_execution(&db, &owner_daemon_id).await;
    let sink = execution_event_sink(Arc::clone(&db), Arc::clone(&event_bus), workspace_root);
    let registry = Arc::new(DaemonConnectionRegistry::new(
        Arc::clone(&event_bus),
        sink.clone() as Arc<dyn DaemonExecutionEventHandler>,
    ));
    register_daemon_connection(&registry, &owner_daemon_id);
    register_daemon_connection(&registry, &other_daemon_id);

    registry.dispatch_incoming(
        &other_daemon_id,
        api_types::DaemonFrame::Notification {
            method: api_types::METHOD_EXECUTION_LOG.to_owned(),
            params: json!({
                "execution_id": execution.id,
                "seq": 1,
                "stream": "stdout",
                "line": "forged log",
                "ts": now_rfc3339(),
            }),
        },
    );
    tokio::time::sleep(Duration::from_millis(50)).await;

    let unchanged = ExecutionRepo::get_by_id(&*db, &execution.id)
        .await
        .expect("execution loads")
        .expect("execution exists");
    assert_eq!(unchanged.status, ExecutionStatus::Running);
    assert_eq!(
        unchanged.last_activity_at.as_deref(),
        Some("1970-01-01T00:00:00Z")
    );
}

#[tokio::test]
async fn execution_host_does_not_follow_a_mutable_agent_daemon_binding() {
    let db = sqlite_db().await;
    let event_bus = Arc::new(EventBus::new(16));
    let workspace_root = std::env::temp_dir().join(format!(
        "forge-daemon-transport-frozen-host-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&workspace_root).expect("workspace root creates");
    let owner_daemon_id = seed_daemon(&db, "frozen-owner-machine").await;
    let replacement_daemon_id = seed_daemon(&db, "mutable-agent-machine").await;
    let (agent_id, execution) = seed_running_execution(&db, &owner_daemon_id).await;
    let agent = AgentRepo::get_by_id(&*db, &agent_id)
        .await
        .expect("Agent loads")
        .expect("Agent exists");
    AgentRepo::update(
        &*db,
        db::UpdateAgent {
            id: agent.id,
            expected_version: agent.version,
            name: None,
            description: None,
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: None,
            config_json: None,
            daemon_id: Some(Some(replacement_daemon_id.clone())),
            max_concurrent_tasks: None,
            heartbeat_interval_seconds: None,
            max_missed_heartbeats: None,
            status: None,
            last_heartbeat_at: None,
            is_default: None,
            paused: None,
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("Agent daemon binding changes after admission");

    let sink = execution_event_sink(Arc::clone(&db), Arc::clone(&event_bus), workspace_root);
    let registry = Arc::new(DaemonConnectionRegistry::new(
        Arc::clone(&event_bus),
        sink as Arc<dyn DaemonExecutionEventHandler>,
    ));
    register_daemon_connection(&registry, &owner_daemon_id);
    register_daemon_connection(&registry, &replacement_daemon_id);

    registry.dispatch_incoming(
        &replacement_daemon_id,
        api_types::DaemonFrame::Notification {
            method: api_types::METHOD_EXECUTION_LOG.to_owned(),
            params: json!({
                "execution_id": execution.id,
                "seq": 1,
                "stream": "stdout",
                "line": "replacement daemon must not own this execution",
                "ts": now_rfc3339(),
            }),
        },
    );
    tokio::time::sleep(Duration::from_millis(50)).await;

    let unchanged = ExecutionRepo::get_by_id(&*db, &execution.id)
        .await
        .expect("execution loads")
        .expect("execution exists");
    assert_eq!(
        unchanged.last_activity_at.as_deref(),
        Some("1970-01-01T00:00:00Z")
    );

    registry.dispatch_incoming(
        &owner_daemon_id,
        api_types::DaemonFrame::Notification {
            method: api_types::METHOD_EXECUTION_LOG.to_owned(),
            params: json!({
                "execution_id": execution.id,
                "seq": 1,
                "stream": "stdout",
                "line": "frozen daemon owns this execution",
                "ts": now_rfc3339(),
            }),
        },
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let updated = ExecutionRepo::get_by_id(&*db, &execution.id)
            .await
            .expect("execution loads")
            .expect("execution exists");
        if updated.last_activity_at.as_deref() != Some("1970-01-01T00:00:00Z") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "frozen daemon notification was not accepted"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn legacy_execution_snapshot_without_resolved_daemon_fails_closed() {
    let db = sqlite_db().await;
    let owner_daemon_id = seed_daemon(&db, "legacy-owner-machine").await;
    let (_agent_id, mut execution) = seed_running_execution(&db, &owner_daemon_id).await;
    execution.executor_config_snapshot_json = Some(
        json!({
            "agent_daemon_id": owner_daemon_id,
            "executor_type": "codex",
            "config": {}
        })
        .to_string(),
    );

    let error = super::router::resolved_daemon_id_for_execution(&execution)
        .expect_err("a pre-field snapshot cannot select the current Agent host");
    assert!(matches!(error, ServiceError::InvalidOperation { .. }));
}

#[tokio::test]
async fn execution_log_for_unknown_execution_is_ignored() {
    let db = sqlite_db().await;
    let event_bus = Arc::new(EventBus::new(16));
    let workspace_root = std::env::temp_dir().join(format!(
        "forge-daemon-transport-unknown-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&workspace_root).expect("workspace root creates");
    let owner_daemon_id = seed_daemon(&db, "owner-machine-unknown").await;
    let sink = execution_event_sink(Arc::clone(&db), Arc::clone(&event_bus), workspace_root);
    let registry = Arc::new(DaemonConnectionRegistry::new(
        Arc::clone(&event_bus),
        sink as Arc<dyn DaemonExecutionEventHandler>,
    ));
    register_daemon_connection(&registry, &owner_daemon_id);

    registry.dispatch_incoming(
        &owner_daemon_id,
        api_types::DaemonFrame::Notification {
            method: api_types::METHOD_EXECUTION_LOG.to_owned(),
            params: json!({
                "execution_id": new_uuid_v4(),
                "seq": 1,
                "stream": "stdout",
                "line": "missing execution",
                "ts": now_rfc3339(),
            }),
        },
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn execution_log_from_owner_updates_last_activity_at() {
    let db = sqlite_db().await;
    let event_bus = Arc::new(EventBus::new(16));
    let workspace_root = std::env::temp_dir().join(format!(
        "forge-daemon-transport-activity-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&workspace_root).expect("workspace root creates");
    let owner_daemon_id = seed_daemon(&db, "owner-machine-activity").await;
    let (_agent_id, execution) = seed_running_execution(&db, &owner_daemon_id).await;
    let sink = execution_event_sink(Arc::clone(&db), Arc::clone(&event_bus), workspace_root);
    let registry = Arc::new(DaemonConnectionRegistry::new(
        Arc::clone(&event_bus),
        sink as Arc<dyn DaemonExecutionEventHandler>,
    ));
    register_daemon_connection(&registry, &owner_daemon_id);
    let activity_ts = now_rfc3339();

    registry.dispatch_incoming(
        &owner_daemon_id,
        api_types::DaemonFrame::Notification {
            method: api_types::METHOD_EXECUTION_LOG.to_owned(),
            params: json!({
                "execution_id": execution.id,
                "seq": 1,
                "stream": "stdout",
                "line": "activity bump",
                "ts": activity_ts,
            }),
        },
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let updated = ExecutionRepo::get_by_id(&*db, &execution.id)
            .await
            .expect("execution loads")
            .expect("execution exists");
        if updated.last_activity_at.as_deref() != Some("1970-01-01T00:00:00Z") {
            assert_ne!(
                updated.last_activity_at.as_deref(),
                Some("1970-01-01T00:00:00Z")
            );
            assert!(updated.logs_path.is_some());
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "execution last_activity_at was not updated"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn unpinned_remote_usage_logs_use_execution_daemon_provenance() {
    let db = sqlite_db().await;
    let event_bus = Arc::new(EventBus::new(16));
    let workspace_root = std::env::temp_dir().join(format!(
        "forge-daemon-transport-usage-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&workspace_root).expect("workspace root creates");
    let owner_daemon_id = seed_daemon(&db, "owner-machine-usage").await;
    let (agent_id, execution) = seed_running_execution(&db, &owner_daemon_id).await;
    let agent = AgentRepo::get_by_id(&*db, &agent_id)
        .await
        .expect("agent loads")
        .expect("agent exists");
    AgentRepo::update(
        &*db,
        UpdateAgent {
            id: agent.id,
            expected_version: agent.version,
            name: None,
            description: None,
            model: None,
            reasoning_effort: None,
            permission_policy: None,
            prompt_template: None,
            capabilities_json: None,
            config_json: None,
            daemon_id: Some(None),
            max_concurrent_tasks: None,
            heartbeat_interval_seconds: None,
            max_missed_heartbeats: None,
            status: None,
            last_heartbeat_at: None,
            is_default: None,
            paused: None,
            updated_at: now_rfc3339(),
        },
    )
    .await
    .expect("agent is unpinned");
    sqlx::query(
        "UPDATE execution
         SET executor_config_snapshot_json = ?
         WHERE id = ?",
    )
    .bind(
        json!({
            "executor_type": "codex",
            "config": { "env": { "CODEX_HOME": "~/.codex" } },
            "agent_daemon_id": null,
            "resolved_daemon_id": owner_daemon_id
        })
        .to_string(),
    )
    .bind(&execution.id)
    .execute(db.pool())
    .await
    .expect("execution snapshot updates");
    let sink = execution_event_sink(Arc::clone(&db), Arc::clone(&event_bus), workspace_root);
    let registry = Arc::new(DaemonConnectionRegistry::new(
        Arc::clone(&event_bus),
        sink as Arc<dyn DaemonExecutionEventHandler>,
    ));
    register_daemon_connection(&registry, &owner_daemon_id);

    registry.dispatch_incoming(
        &owner_daemon_id,
        api_types::DaemonFrame::Notification {
            method: api_types::METHOD_EXECUTION_LOG.to_owned(),
            params: json!({
                "execution_id": execution.id,
                "seq": 1,
                "stream": "stdout",
                "line": "rate limits",
                "ts": now_rfc3339(),
                "kind": "session_info",
                "payload": {
                    "method": "account/rateLimits/updated",
                    "params": { "planType": "plus", "primary": { "usedPercent": 21 } }
                }
            }),
        },
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let row = sqlx::query(
            "SELECT source, account_key, daemon_id, execution_id
             FROM account_usage_snapshot WHERE execution_id = ?",
        )
        .bind(&execution.id)
        .fetch_all(db.pool())
        .await
        .expect("usage rows query");
        if row.len() == 1 {
            assert_eq!(row[0].get::<String, _>("source"), "provider_event");
            assert_eq!(
                row[0].get::<String, _>("account_key"),
                format!("codex@{owner_daemon_id}:home=relative:~/.codex")
            );
            assert_eq!(row[0].get::<String, _>("daemon_id"), owner_daemon_id);
            assert_eq!(row[0].get::<String, _>("execution_id"), execution.id);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "usage observation missing"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    sqlx::query(
        "UPDATE execution
         SET executor_config_snapshot_json = ?
         WHERE id = ?",
    )
    .bind(
        json!({
            "executor_type": "cursor",
            "config": {},
            "resolved_daemon_id": owner_daemon_id
        })
        .to_string(),
    )
    .bind(&execution.id)
    .execute(db.pool())
    .await
    .expect("cursor execution snapshot updates");
    registry.dispatch_incoming(
        &owner_daemon_id,
        api_types::DaemonFrame::Notification {
            method: api_types::METHOD_EXECUTION_LOG.to_owned(),
            params: json!({
                "execution_id": execution.id,
                "seq": 2,
                "stream": "heartbeat",
                "line": "cursor usage",
                "ts": now_rfc3339(),
                "kind": "session_info",
                "log_stream": "heartbeat",
                "payload": {
                    "method": "forge/cursor/usage",
                    "params": { "plan": "pro", "categories": { "included": 19 } },
                    "source": "cursor_poll"
                }
            }),
        },
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let rows = sqlx::query(
            "SELECT source, account_key, daemon_id, execution_id
             FROM account_usage_snapshot WHERE execution_id = ? ORDER BY captured_at",
        )
        .bind(&execution.id)
        .fetch_all(db.pool())
        .await
        .expect("cursor usage rows query");
        if rows.len() == 2 {
            let cursor = rows
                .iter()
                .find(|row| row.get::<String, _>("source") == "cursor_poll")
                .expect("cursor poll row");
            assert_eq!(
                cursor.get::<String, _>("account_key"),
                format!("cursor@{owner_daemon_id}")
            );
            assert_eq!(cursor.get::<String, _>("daemon_id"), owner_daemon_id);
            assert_eq!(cursor.get::<String, _>("execution_id"), execution.id);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "cursor usage observation missing"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn execution_terminal_from_non_owner_daemon_is_rejected() {
    let db = sqlite_db().await;
    let event_bus = Arc::new(EventBus::new(16));
    let workspace_root = std::env::temp_dir().join(format!(
        "forge-daemon-transport-terminal-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&workspace_root).expect("workspace root creates");
    let owner_daemon_id = seed_daemon(&db, "owner-machine-terminal").await;
    let other_daemon_id = seed_daemon(&db, "other-machine-terminal").await;
    let (_agent_id, execution) = seed_running_execution(&db, &owner_daemon_id).await;
    let sink = execution_event_sink(Arc::clone(&db), Arc::clone(&event_bus), workspace_root);
    let registry = Arc::new(DaemonConnectionRegistry::new(
        Arc::clone(&event_bus),
        sink as Arc<dyn DaemonExecutionEventHandler>,
    ));
    register_daemon_connection(&registry, &owner_daemon_id);
    register_daemon_connection(&registry, &other_daemon_id);

    registry.dispatch_incoming(
        &other_daemon_id,
        api_types::DaemonFrame::Notification {
            method: api_types::METHOD_EXECUTION_TERMINAL.to_owned(),
            params: json!({
                "execution_id": execution.id,
                "exit_code": 0,
                "ts": now_rfc3339(),
                "status": "completed",
            }),
        },
    );
    tokio::time::sleep(Duration::from_millis(50)).await;

    let unchanged = ExecutionRepo::get_by_id(&*db, &execution.id)
        .await
        .expect("execution loads")
        .expect("execution exists");
    assert_eq!(unchanged.status, ExecutionStatus::Running);
}
