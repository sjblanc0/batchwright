use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use batchwright::config::SchedulerMode;
use batchwright::worker::{
    CancelOutcome, Worker, WorkerCapabilities, WorkerError, WorkerGeneration, WorkerRequest,
    WorkerStatus,
};
use tokio::sync::watch;

struct RestrictedWorker {
    status: watch::Receiver<WorkerStatus>,
}

impl RestrictedWorker {
    fn new() -> Self {
        let (_tx, rx) = watch::channel(WorkerStatus::default());
        Self { status: rx }
    }
}

#[async_trait]
impl Worker for RestrictedWorker {
    fn capabilities(&self) -> WorkerCapabilities {
        WorkerCapabilities {
            stateful: false,
            cross_request_kv: false,
            batching: false,
            streaming: false,
            cancellation: false,
            max_concurrent_requests: 1,
            max_request_duration: Duration::from_secs(30),
            backend_name: "test",
            transport: "memory",
        }
    }

    fn status(&self) -> WorkerStatus {
        self.status.borrow().clone()
    }

    fn status_receiver(&self) -> watch::Receiver<WorkerStatus> {
        self.status.clone()
    }

    async fn generate(&self, _request: WorkerRequest) -> Result<WorkerGeneration, WorkerError> {
        Err(WorkerError::NotReady)
    }

    async fn cancel(&self, _request_id: u64) -> CancelOutcome {
        CancelOutcome::Unsupported
    }

    async fn shutdown(&self, _wait: Duration) {}
}

#[test]
fn restricted_worker_rejects_batched_scheduling() {
    let worker: Arc<dyn Worker> = Arc::new(RestrictedWorker::new());

    assert_eq!(
        worker
            .capabilities()
            .validate_scheduler(SchedulerMode::Serial),
        Ok(())
    );
    assert!(worker
        .capabilities()
        .validate_scheduler(SchedulerMode::Batched)
        .is_err());
}
