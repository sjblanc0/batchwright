//! Scheduler-facing worker backend contracts.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{mpsc, watch, Mutex};

use crate::config::SchedulerMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyMetadata {
    pub model_id: String,
    pub device: String,
    pub dtype: String,
    pub max_model_len: u32,
    pub vocab_size: u32,
    pub eos_token_id: Option<i32>,
}

#[derive(Debug, Clone, Default)]
pub struct WorkerStatus {
    pub ready: bool,
    pub stopped: bool,
    pub metadata: Option<ReadyMetadata>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GenerationParams {
    pub prompt: String,
    pub max_tokens: u32,
    pub temperature: f32,
    pub top_p: f32,
    pub seed: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    Token {
        request_id: u64,
        sequence_id: u64,
        token_id: i32,
        text: String,
        event_seq: u32,
    },
    Finished {
        request_id: u64,
        sequence_id: u64,
        finish_reason: String,
        prompt_tokens: u32,
        completion_tokens: u32,
    },
    Cancelled {
        request_id: u64,
        sequence_id: u64,
        reason: String,
        prompt_tokens: u32,
        completion_tokens: u32,
    },
    Error {
        request_id: u64,
        sequence_id: u64,
        code: String,
        message: String,
        fatal: bool,
    },
    StepDone {
        request_id: u64,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("worker is not ready")]
    NotReady,
    #[error("worker command channel is closed")]
    Closed,
    #[error("failed to encode worker message: {0}")]
    Encode(#[from] crate::rpc::RpcError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    Sent,
    Unsupported,
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerCapabilities {
    pub stateful: bool,
    pub cross_request_kv: bool,
    pub batching: bool,
    pub streaming: bool,
    pub cancellation: bool,
    pub max_concurrent_requests: u32,
    pub max_request_duration: Duration,
    pub backend_name: &'static str,
    pub transport: &'static str,
}

impl WorkerCapabilities {
    pub fn validate_scheduler(self, mode: SchedulerMode) -> Result<(), &'static str> {
        match mode {
            SchedulerMode::Serial => Ok(()),
            SchedulerMode::Batched if self.stateful && self.batching => Ok(()),
            SchedulerMode::Batched => Err("worker backend does not support batched scheduling"),
        }
    }
}

/// A single-consumer event stream returned by one worker operation.
#[derive(Clone)]
pub struct WorkerEventStream {
    receiver: Arc<Mutex<mpsc::Receiver<WorkerEvent>>>,
}

impl WorkerEventStream {
    pub fn new(receiver: mpsc::Receiver<WorkerEvent>) -> Self {
        Self {
            receiver: Arc::new(Mutex::new(receiver)),
        }
    }

    pub async fn recv(&self) -> Option<WorkerEvent> {
        self.receiver.lock().await.recv().await
    }
}

#[derive(Debug, Clone)]
pub struct WorkerRequest {
    pub params: GenerationParams,
}

pub struct WorkerGeneration {
    pub request_id: u64,
    pub events: WorkerEventStream,
}

#[async_trait]
pub trait WorkerBackend: Send + Sync {
    fn capabilities(&self) -> WorkerCapabilities;
    fn status(&self) -> WorkerStatus;
    fn status_receiver(&self) -> watch::Receiver<WorkerStatus>;
    async fn generate(&self, request: WorkerRequest) -> Result<WorkerGeneration, WorkerError>;
    async fn cancel(&self, request_id: u64) -> CancelOutcome;
    async fn shutdown(&self, wait: Duration);
}

#[async_trait]
pub trait StatefulWorkerBackend: WorkerBackend {
    async fn prefill(
        &self,
        command_id: u64,
        sequence_id: u64,
        params: &GenerationParams,
    ) -> Result<(), WorkerError>;

    async fn decode(&self, command_id: u64, sequence_ids: &[u64]) -> Result<(), WorkerError>;

    async fn cancel_sequence(&self, sequence_id: u64) -> Result<(), WorkerError>;

    fn events(&self) -> WorkerEventStream;
}
