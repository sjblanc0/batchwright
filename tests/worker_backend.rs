use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use batchwright::config::SchedulerMode;
use batchwright::worker::{
    CancelOutcome, WorkerBackend, WorkerCapabilities, WorkerError, WorkerRequest, WorkerStatus,
};
use tokio::sync::watch;

struct RestrictedBackend {
    status: watch::Receiver<WorkerStatus>,
}

impl RestrictedBackend {
    fn new() -> Self {
        let (_tx, rx) = watch::channel(WorkerStatus::default());
        Self { status: rx }
    }
}

#[async_trait]
impl WorkerBackend for RestrictedBackend {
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

    async fn generate(
        &self,
        _request: WorkerRequest,
    ) -> Result<batchwright::worker_backend::WorkerGeneration, WorkerError> {
        Err(WorkerError::NotReady)
    }

    async fn cancel(&self, _request_id: u64) -> CancelOutcome {
        CancelOutcome::Unsupported
    }

    async fn shutdown(&self, _wait: Duration) {}
}

#[test]
fn restricted_backend_rejects_batched_scheduling() {
    let backend: Arc<dyn WorkerBackend> = Arc::new(RestrictedBackend::new());
    assert_eq!(
        backend
            .capabilities()
            .validate_scheduler(SchedulerMode::Serial),
        Ok(())
    );
    assert!(backend
        .capabilities()
        .validate_scheduler(SchedulerMode::Batched)
        .is_err());
}
