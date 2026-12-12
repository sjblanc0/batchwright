//! Native BatchwrightWorker over stdio or a private TCP connection.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::watch;

use crate::worker::{
    GenerationParams, WorkerError, WorkerEventStream, WorkerGeneration, WorkerHandle,
    WorkerRequest, WorkerSpec, WorkerStatus,
};
use crate::worker_contract::{CancelOutcome, StatefulWorker, Worker, WorkerCapabilities};

pub struct BatchwrightWorker {
    handle: WorkerHandle,
    capabilities: WorkerCapabilities,
    events: Option<WorkerEventStream>,
}

impl BatchwrightWorker {
    pub async fn spawn(spec: WorkerSpec) -> Arc<Self> {
        let transport = if spec.command.is_some() {
            "stdio"
        } else {
            "tcp"
        };

        let handle = WorkerHandle::spawn(spec).await;
        Arc::new(Self {
            handle,
            capabilities: native_capabilities(transport),
            events: None,
        })
    }

    pub async fn spawn_batched(spec: WorkerSpec) -> Arc<Self> {
        let transport = if spec.command.is_some() {
            "stdio"
        } else {
            "tcp"
        };

        let (handle, events) = WorkerHandle::spawn_batched(spec).await;
        Arc::new(Self {
            handle,
            capabilities: native_capabilities(transport),
            events: Some(WorkerEventStream::new(events)),
        })
    }

    pub fn handle(&self) -> &WorkerHandle {
        &self.handle
    }
}

fn native_capabilities(transport: &'static str) -> WorkerCapabilities {
    WorkerCapabilities {
        stateful: true,
        cross_request_kv: true,
        batching: true,
        streaming: true,
        cancellation: true,
        max_concurrent_requests: 1,
        max_request_duration: Duration::from_secs(3_600),
        backend_name: "native",
        transport,
    }
}

#[async_trait]
impl Worker for BatchwrightWorker {
    fn capabilities(&self) -> WorkerCapabilities {
        self.capabilities
    }

    fn status(&self) -> WorkerStatus {
        self.handle.status()
    }

    fn status_receiver(&self) -> watch::Receiver<WorkerStatus> {
        self.handle.status_receiver()
    }

    async fn generate(&self, request: WorkerRequest) -> Result<WorkerGeneration, WorkerError> {
        let session = self.handle.start_generation(request.params).await?;

        Ok(WorkerGeneration {
            request_id: session.worker_request_id,
            events: WorkerEventStream::new(session.events),
        })
    }

    async fn cancel(&self, request_id: u64) -> CancelOutcome {
        self.handle.cancel_request(request_id).await;
        CancelOutcome::Sent
    }

    async fn shutdown(&self, wait: Duration) {
        self.handle.shutdown(wait).await;
    }
}

#[async_trait]
impl StatefulWorker for BatchwrightWorker {
    async fn prefill(
        &self,
        command_id: u64,
        sequence_id: u64,
        params: &GenerationParams,
    ) -> Result<(), WorkerError> {
        self.handle.prefill(command_id, sequence_id, params).await
    }

    async fn decode(&self, command_id: u64, sequence_ids: &[u64]) -> Result<(), WorkerError> {
        self.handle.decode(command_id, sequence_ids).await
    }

    async fn cancel_sequence(&self, sequence_id: u64) -> Result<(), WorkerError> {
        self.handle.cancel_sequence(sequence_id).await;
        Ok(())
    }

    fn events(&self) -> WorkerEventStream {
        self.events
            .clone()
            .expect("batched native worker has an event stream")
    }
}
