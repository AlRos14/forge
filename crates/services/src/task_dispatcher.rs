use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use events::EventBus;
use tokio::sync::Notify;
use tracing::Instrument;

use crate::{project_plan::ProjectPlanService, Result, TaskService};

mod active_recovery;
mod dispatch;
mod fallback;
mod integration;
mod range_review_prompt;
mod retirement;
pub(crate) use dispatch::work_unit_consumption_context;
pub(crate) use retirement::RETIREMENT;

pub use dispatch::DispatchOutcome;

pub struct TaskDispatcher {
    db: Arc<db::SqliteDb>,
    event_bus: Arc<EventBus>,
    task_service: Arc<TaskService>,
    check_interval: Duration,
    stopped: AtomicBool,
    stop_notify: Notify,
    #[cfg(test)]
    after_auto_admission_barrier: Option<Arc<tokio::sync::Barrier>>,
    #[cfg(test)]
    after_pending_snapshot_barrier: Option<Arc<tokio::sync::Barrier>>,
}

impl TaskDispatcher {
    const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(10);

    pub fn new(
        db: Arc<db::SqliteDb>,
        event_bus: Arc<EventBus>,
        task_service: Arc<TaskService>,
    ) -> Self {
        Self::with_check_interval(db, event_bus, task_service, Self::DEFAULT_CHECK_INTERVAL)
    }

    pub fn with_check_interval(
        db: Arc<db::SqliteDb>,
        event_bus: Arc<EventBus>,
        task_service: Arc<TaskService>,
        check_interval: Duration,
    ) -> Self {
        Self {
            db,
            event_bus,
            task_service,
            check_interval,
            stopped: AtomicBool::new(false),
            stop_notify: Notify::new(),
            #[cfg(test)]
            after_auto_admission_barrier: None,
            #[cfg(test)]
            after_pending_snapshot_barrier: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_after_auto_admission_barrier(
        mut self,
        barrier: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.after_auto_admission_barrier = Some(barrier);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_after_pending_snapshot_barrier(
        mut self,
        barrier: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.after_pending_snapshot_barrier = Some(barrier);
        self
    }

    pub fn start(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        let event_bus_strong_count = Arc::strong_count(&self.event_bus);
        tokio::spawn(
            async move {
                tracing::info!(
                    check_interval_seconds = self.check_interval.as_secs(),
                    "task dispatcher started"
                );
                while !self.is_stopped() {
                    if let Err(error) = self.check_once().await {
                        tracing::warn!(%error, "task dispatcher check failed");
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(self.check_interval) => {}
                        _ = self.stop_notify.notified() => {}
                    }
                }
                tracing::info!("task dispatcher stopped");
            }
            .instrument(tracing::info_span!(
                "task.dispatcher",
                event_bus_strong_count = event_bus_strong_count
            )),
        )
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.stop_notify.notify_one();
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    #[tracing::instrument(skip(self))]
    pub async fn check_once(&self) -> Result<u64> {
        // The dispatcher aggregates several large admission scanners. Keep
        // that state machine on the heap so callers (the runtime loop and
        // integration tests) do not embed it in their own stack frames.
        Box::pin(self.check_once_inner()).await
    }

    async fn check_once_inner(&self) -> Result<u64> {
        let pending_starts = Box::pin(self.recover_pending_provider_starts()).await?;
        let auto_recovered = Box::pin(self.recover_auto_cancelled_work_unit_executions()).await?;
        let transport_resumed = Box::pin(self.resume_interrupted_workers()).await?;
        let plan_service =
            ProjectPlanService::new(Arc::clone(&self.db), Arc::clone(&self.event_bus));
        let project_plan_requests = Box::pin(plan_service.check_once()).await?;
        let fallback_resolutions = Box::pin(self.process_work_unit_fallbacks()).await?;
        // Integrate exact authorized completed results before admitting later
        // dependent scopes. This is local Git integration, not Task merge,
        // publication, review approval, or Task completion.
        let integrated_units = Box::pin(self.integrate_eligible_work_units()).await?;
        let dispatched_units = Box::pin(self.dispatch_eligible_work_units()).await?;
        let dispatched = pending_starts
            + dispatched_units
            + auto_recovered
            + transport_resumed
            + project_plan_requests
            + fallback_resolutions
            + integrated_units;

        tracing::info!(
            dispatched_tasks = dispatched,
            integrated_units,
            project_plan_requests,
            "task dispatcher check completed"
        );
        Ok(dispatched)
    }
}
