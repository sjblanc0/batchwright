//! Request-scoped AWS Lambda worker backend.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{mpsc, watch};

use crate::lambda_invoker::{LambdaInvokeRequest, LambdaInvoker};
use crate::worker_contract::{
    CancelOutcome, ReadyMetadata, Worker, WorkerCapabilities, WorkerError, WorkerEvent,
    WorkerEventStream, WorkerGeneration, WorkerRequest, WorkerStatus,
};

#[derive(Debug, Clone)]
pub struct LambdaWorkerSettings {
    pub model_id: String,
    pub max_model_len: u32,
    pub function_arn: String,
    pub qualifier: String,
    pub invocation_timeout: Duration,
    pub max_concurrency: u32,
    pub payload_limit_bytes: usize,
}

pub struct LambdaWorker {
    settings: LambdaWorkerSettings,
    invoker: Arc<dyn LambdaInvoker>,
    status_tx: watch::Sender<WorkerStatus>,
    status_rx: watch::Receiver<WorkerStatus>,
    next_request_id: AtomicU64,
}

impl LambdaWorker {
    pub fn new(settings: LambdaWorkerSettings, invoker: Arc<dyn LambdaInvoker>) -> Arc<Self> {
        let status = WorkerStatus {
            ready: true,
            stopped: false,
            metadata: Some(ReadyMetadata {
                model_id: settings.model_id.clone(),
                device: "cpu".into(),
                dtype: "float32".into(),
                max_model_len: settings.max_model_len,
                vocab_size: 0,
                eos_token_id: None,
            }),
            error: None,
        };

        let (status_tx, status_rx) = watch::channel(status);

        Arc::new(Self {
            settings,
            invoker,
            status_tx,
            status_rx,
            next_request_id: AtomicU64::new(1),
        })
    }

    pub fn settings(&self) -> &LambdaWorkerSettings {
        &self.settings
    }
}

#[derive(Debug, Deserialize)]
struct LambdaResponse {
    version: u32,
    request_id: u64,
    model: String,
    #[serde(default)]
    tokens: Vec<LambdaResponseToken>,
    #[serde(default)]
    text: String,
    finish_reason: String,
    prompt_tokens: u32,
    completion_tokens: u32,
}

#[derive(Debug, Deserialize)]
struct LambdaResponseToken {
    token_id: i32,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Deserialize)]
struct LambdaErrorPayload {
    error: LambdaErrorBody,
}

#[derive(Debug, Deserialize)]
struct LambdaErrorBody {
    code: String,
    message: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum LambdaPayload {
    Success(LambdaResponse),
    Error(LambdaErrorPayload),
}

#[async_trait]
impl Worker for LambdaWorker {
    fn capabilities(&self) -> WorkerCapabilities {
        WorkerCapabilities {
            stateful: false,
            cross_request_kv: false,
            batching: false,
            streaming: false,
            cancellation: false,
            max_concurrent_requests: self.settings.max_concurrency,
            max_request_duration: self.settings.invocation_timeout,
            backend_name: "aws-lambda",
            transport: "lambda",
        }
    }

    fn status(&self) -> WorkerStatus {
        self.status_rx.borrow().clone()
    }

    fn status_receiver(&self) -> watch::Receiver<WorkerStatus> {
        self.status_rx.clone()
    }

    async fn generate(&self, request: WorkerRequest) -> Result<WorkerGeneration, WorkerError> {
        if !self.status().ready {
            return Err(WorkerError::NotReady);
        }

        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let params = request.params;

        let payload = serde_json::to_vec(&json!({
            "version": 1,
            "request_id": request_id,
            "model": self.settings.model_id,
            "prompt": params.prompt,
            "max_tokens": params.max_tokens,
            "temperature": params.temperature,
            "top_p": params.top_p,
            "seed": params.seed,
        }))
        .map_err(|_| WorkerError::Closed)?;

        if payload.len() > self.settings.payload_limit_bytes {
            return Err(WorkerError::Closed);
        }

        let (event_tx, event_rx) = mpsc::channel(64);
        let invoker = self.invoker.clone();
        let settings = self.settings.clone();

        tokio::spawn(async move {
            let response = invoker
                .invoke(LambdaInvokeRequest {
                    function_arn: settings.function_arn,
                    qualifier: settings.qualifier,
                    payload,
                    invocation_timeout: settings.invocation_timeout,
                })
                .await;

            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    let _ = event_tx
                        .send(WorkerEvent::Error {
                            request_id,
                            sequence_id: request_id,
                            code: "worker_unavailable".into(),
                            message: format!("Lambda invocation failed: {error}"),
                            fatal: false,
                        })
                        .await;
                    return;
                }
            };

            let payload: LambdaPayload = match serde_json::from_slice(&response.payload) {
                Ok(payload) => payload,
                Err(_) => {
                    let _ = event_tx
                        .send(WorkerEvent::Error {
                            request_id,
                            sequence_id: request_id,
                            code: "worker_unavailable".into(),
                            message: "Lambda returned malformed JSON".into(),
                            fatal: false,
                        })
                        .await;
                    return;
                }
            };

            let response = match payload {
                LambdaPayload::Success(response) => response,
                LambdaPayload::Error(error) => {
                    let _ = event_tx
                        .send(WorkerEvent::Error {
                            request_id,
                            sequence_id: request_id,
                            code: error.error.code,
                            message: error.error.message,
                            fatal: false,
                        })
                        .await;
                    return;
                }
            };

            if response.version != 1
                || response.request_id != request_id
                || response.model != settings.model_id
            {
                let _ = event_tx
                    .send(WorkerEvent::Error {
                        request_id,
                        sequence_id: request_id,
                        code: "model_mismatch".into(),
                        message: "Lambda response did not match the invocation".into(),
                        fatal: false,
                    })
                    .await;
                return;
            }

            if response.tokens.is_empty() && !response.text.is_empty() {
                let _ = event_tx
                    .send(WorkerEvent::Token {
                        request_id,
                        sequence_id: request_id,
                        token_id: -1,
                        text: response.text,
                        event_seq: 1,
                    })
                    .await;
            } else {
                for (event_seq, token) in (1_u32..).zip(response.tokens) {
                    if event_tx
                        .send(WorkerEvent::Token {
                            request_id,
                            sequence_id: request_id,
                            token_id: token.token_id,
                            text: token.text,
                            event_seq,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }

            let _ = event_tx
                .send(WorkerEvent::Finished {
                    request_id,
                    sequence_id: request_id,
                    finish_reason: response.finish_reason,
                    prompt_tokens: response.prompt_tokens,
                    completion_tokens: response.completion_tokens,
                })
                .await;
        });

        Ok(WorkerGeneration {
            request_id,
            events: WorkerEventStream::new(event_rx),
        })
    }

    async fn cancel(&self, _request_id: u64) -> CancelOutcome {
        CancelOutcome::Unsupported
    }

    async fn shutdown(&self, _wait: Duration) {
        let mut status = self.status();
        status.ready = false;
        status.stopped = true;
        let _ = self.status_tx.send(status);
    }
}
