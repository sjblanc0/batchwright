use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use batchwright::lambda_invoker::{
    LambdaInvokeError, LambdaInvokeRequest, LambdaInvokeResponse, LambdaInvoker,
};
use batchwright::worker::{
    CancelOutcome, Worker, WorkerError, WorkerEvent, WorkerRequest, WorkerStatus,
};
use batchwright::worker_lambda::{LambdaWorker, LambdaWorkerSettings};
use serde_json::json;

struct MockInvoker {
    requests: Mutex<Vec<LambdaInvokeRequest>>,
    response: Mutex<Option<Result<LambdaInvokeResponse, LambdaInvokeError>>>,
}

impl MockInvoker {
    fn new(response: Result<LambdaInvokeResponse, LambdaInvokeError>) -> Arc<Self> {
        Arc::new(Self {
            requests: Mutex::new(Vec::new()),
            response: Mutex::new(Some(response)),
        })
    }

    fn requests(&self) -> Vec<LambdaInvokeRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl LambdaInvoker for MockInvoker {
    async fn invoke(
        &self,
        request: LambdaInvokeRequest,
    ) -> Result<LambdaInvokeResponse, LambdaInvokeError> {
        self.requests.lock().unwrap().push(request);
        self.response
            .lock()
            .unwrap()
            .take()
            .expect("mock response already consumed")
    }
}

fn settings() -> LambdaWorkerSettings {
    LambdaWorkerSettings {
        model_id: "tiny-lambda".into(),
        max_model_len: 128,
        function_arn: "arn:aws:lambda:us-east-1:123456789012:function:test".into(),
        qualifier: "live".into(),
        invocation_timeout: Duration::from_secs(5),
        max_concurrency: 4,
        payload_limit_bytes: 64 * 1024,
    }
}

fn ok_response(request_id: u64) -> LambdaInvokeResponse {
    LambdaInvokeResponse {
        payload: serde_json::to_vec(&json!({
            "version": 1,
            "request_id": request_id,
            "model": "tiny-lambda",
            "tokens": [
                {"token_id": 1, "text": "a"},
                {"token_id": 2, "text": "b"}
            ],
            "text": "ab",
            "finish_reason": "length",
            "prompt_tokens": 2,
            "completion_tokens": 2
        }))
        .unwrap(),
        function_error: None,
    }
}

fn params() -> WorkerRequest {
    WorkerRequest {
        params: batchwright::worker::GenerationParams {
            prompt: "hello".into(),
            max_tokens: 2,
            temperature: 0.0,
            top_p: 1.0,
            seed: Some(7),
        },
    }
}

async fn next_terminal(worker: &LambdaWorker, request: WorkerRequest) -> Vec<WorkerEvent> {
    let generation = worker.generate(request).await.unwrap();

    let mut events = Vec::new();
    while let Some(event) = generation.events.recv().await {
        events.push(event.clone());
        if matches!(
            event,
            WorkerEvent::Finished { .. }
                | WorkerEvent::Error { .. }
                | WorkerEvent::Cancelled { .. }
        ) {
            break;
        }
    }
    events
}

#[tokio::test]
async fn lambda_worker_exposes_request_scoped_capabilities() {
    let worker = LambdaWorker::new(settings(), MockInvoker::new(Ok(ok_response(1))));
    let capabilities = worker.capabilities();

    assert!(!capabilities.stateful);
    assert!(!capabilities.cross_request_kv);
    assert!(!capabilities.batching);
    assert!(!capabilities.streaming);
    assert!(!capabilities.cancellation);
    assert_eq!(capabilities.max_concurrent_requests, 4);

    assert!(worker.status().ready);
    assert_eq!(worker.cancel(1).await, CancelOutcome::Unsupported);
}

#[tokio::test]
async fn lambda_worker_maps_tokens_and_finish() {
    let invoker = MockInvoker::new(Ok(ok_response(1)));
    let worker = LambdaWorker::new(settings(), invoker.clone());
    let events = next_terminal(&worker, params()).await;

    assert!(matches!(events[0], WorkerEvent::Token { token_id: 1, .. }));
    assert!(matches!(events[1], WorkerEvent::Token { token_id: 2, .. }));
    assert!(matches!(
        events.last(),
        Some(WorkerEvent::Finished {
            completion_tokens: 2,
            ..
        })
    ));

    let request = invoker.requests().pop().unwrap();
    assert_eq!(request.function_arn, settings().function_arn);
    assert_eq!(request.qualifier, "live");
    let body: serde_json::Value = serde_json::from_slice(&request.payload).unwrap();
    assert_eq!(body["model"], "tiny-lambda");
    assert_eq!(body["prompt"], "hello");
    assert_eq!(body["seed"], 7);
}

#[tokio::test]
async fn lambda_worker_maps_model_mismatch_to_error() {
    let mut response = ok_response(1);
    response.payload = serde_json::to_vec(&json!({
        "version": 1,
        "request_id": 1,
        "model": "wrong",
        "tokens": [],
        "finish_reason": "length",
        "prompt_tokens": 1,
        "completion_tokens": 1
    }))
    .unwrap();

    let worker = LambdaWorker::new(settings(), MockInvoker::new(Ok(response)));
    let events = next_terminal(&worker, params()).await;

    assert!(matches!(
        events.last(),
        Some(WorkerEvent::Error { code, .. }) if code == "model_mismatch"
    ));
}

#[tokio::test]
async fn lambda_worker_maps_error_envelope() {
    let response = LambdaInvokeResponse {
        payload: serde_json::to_vec(&json!({
            "error": {"code": "model_mismatch", "message": "wrong model"}
        }))
        .unwrap(),
        function_error: None,
    };

    let worker = LambdaWorker::new(settings(), MockInvoker::new(Ok(response)));
    let events = next_terminal(&worker, params()).await;

    assert!(matches!(
        events.last(),
        Some(WorkerEvent::Error { code, .. }) if code == "model_mismatch"
    ));
}

#[tokio::test]
async fn lambda_worker_maps_invocation_and_json_failures() {
    let worker = LambdaWorker::new(
        settings(),
        MockInvoker::new(Err(LambdaInvokeError::Timeout)),
    );
    let events = next_terminal(&worker, params()).await;

    assert!(matches!(
        events.last(),
        Some(WorkerEvent::Error { code, .. }) if code == "worker_unavailable"
    ));

    let worker = LambdaWorker::new(
        settings(),
        MockInvoker::new(Ok(LambdaInvokeResponse {
            payload: b"not-json".to_vec(),
            function_error: None,
        })),
    );
    let events = next_terminal(&worker, params()).await;
    assert!(matches!(events.last(), Some(WorkerEvent::Error { .. })));
}

#[tokio::test]
async fn lambda_worker_rejects_oversized_payloads_and_shuts_down() {
    let worker = LambdaWorker::new(settings(), MockInvoker::new(Ok(ok_response(1))));
    let mut request = params();
    request.params.prompt = "x".repeat(64 * 1024);

    assert!(matches!(
        worker.generate(request).await,
        Err(WorkerError::Closed)
    ));

    worker.shutdown(Duration::from_secs(1)).await;
    assert_eq!(
        worker.status(),
        WorkerStatus {
            ready: false,
            stopped: true,
            metadata: worker.status().metadata,
            error: None,
        }
    );
}
