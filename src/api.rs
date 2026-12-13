//! Axum HTTP and SSE surface.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::rejection::JsonRejection;
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tracing::{info, warn};
use uuid::Uuid;

use crate::admission::{AdmissionQueue, CancelSignal, Job, JobEvent};
use crate::config::Config;
use crate::error::{ApiError, ServeError};
use crate::metrics::ModelMetrics;
use crate::registry::{ModelRegistry, ModelRuntime};
use crate::router::RoutableModel;

async fn wait_for_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {}
            _ = terminate.recv() => {}
        }
    }

    #[cfg(not(unix))]
    {
        let _ = ctrl_c.await;
    }
}

async fn wait_for_shutdown(mut shutdown: watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }

    let _ = shutdown.changed().await;
}

fn shutdown_timeout(grace: Duration) -> Duration {
    grace + Duration::from_secs(2)
}

pub struct AppState {
    pub registry: Arc<ModelRegistry>,
    pub shutdown: watch::Receiver<bool>,
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/v1/models", get(list_models))
        .route("/v1/completions", post(completions))
        .route("/metrics", get(metrics))
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

#[derive(Debug, Deserialize)]
struct ReadyQuery {
    model: Option<String>,
}

async fn readyz(State(state): State<Arc<AppState>>, Query(query): Query<ReadyQuery>) -> Response {
    if let Some(model_id) = query.model {
        let request_id = public_request_id();
        let Some(model) = state.registry.lookup(&model_id) else {
            return ApiError::not_found(request_id).into_response();
        };

        let ready = model.is_ready();
        let status = if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        return (
            status,
            Json(json!({
                "model": model_id,
                "ready": ready,
            })),
        )
            .into_response();
    }

    let models: Vec<_> = state
        .registry
        .models()
        .map(|model| {
            json!({
                "id": model.config.id,
                "ready": model.is_ready(),
            })
        })
        .collect();

    let any_ready = state.registry.models().any(|model| model.is_ready());
    let status = if any_ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(json!({"ready": any_ready, "models": models}))).into_response()
}

async fn list_models(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let models: Vec<_> = state
        .registry
        .models()
        .map(|model| model.public_model())
        .collect();
    Json(json!({"models": models}))
}

async fn metrics(State(state): State<Arc<AppState>>) -> Response {
    let body = state.registry.metrics_text();
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompletionRequest {
    model: Option<String>,
    prompt: Option<String>,
    max_tokens: Option<u32>,
    #[serde(default)]
    temperature: f32,
    #[serde(default = "default_top_p")]
    top_p: f32,
    seed: Option<i64>,
    #[serde(default)]
    stream: bool,
}

fn default_top_p() -> f32 {
    1.0
}

#[derive(Debug, Serialize)]
struct CompletionResponse {
    id: String,
    object: &'static str,
    created: u64,
    model: String,
    choices: Vec<Choice>,
    usage: Usage,
}

#[derive(Debug, Serialize)]
struct Choice {
    index: u32,
    text: String,
    finish_reason: String,
}

#[derive(Debug, Serialize, Clone, Copy)]
struct Usage {
    prompt_tokens: u32,
    completion_tokens: u32,
    total_tokens: u32,
}

struct JobGuard {
    queue: Arc<AdmissionQueue>,
    job: Arc<Job>,
    armed: bool,
}

impl JobGuard {
    fn new(queue: Arc<AdmissionQueue>, job: Arc<Job>) -> Self {
        Self {
            queue,
            job,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if self.armed {
            self.queue.cancel_job(&self.job);
        }
    }
}

async fn completions(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<CompletionRequest>, JsonRejection>,
) -> Response {
    let request_id = public_request_id();
    if *state.shutdown.borrow() {
        return ApiError::shutting_down(request_id).into_response();
    }

    let Json(request) = match payload {
        Ok(payload) => payload,
        Err(_) => return ApiError::bad_json(request_id).into_response(),
    };

    let Some(model_id) = request.model else {
        return ApiError::missing_required(request_id).into_response();
    };
    let Some(prompt) = request.prompt else {
        return ApiError::missing_required(request_id).into_response();
    };

    let Some(max_tokens) = request.max_tokens else {
        return ApiError::missing_required(request_id).into_response();
    };

    let model = match state.registry.route(&model_id) {
        Ok(model) => model,
        Err(crate::router::RouteError::Unknown) => {
            return ApiError::not_found(request_id).into_response();
        }
        Err(crate::router::RouteError::NotReady) => {
            if let Some(model) = state.registry.lookup(&model_id) {
                model.metrics.record_error("model_not_ready");
            }
            return ApiError::not_ready(request_id).into_response();
        }
    };

    if prompt.is_empty()
        || max_tokens == 0
        || !request.temperature.is_finite()
        || request.temperature < 0.0
        || !request.top_p.is_finite()
        || request.top_p <= 0.0
        || request.top_p > 1.0
    {
        return ApiError::invalid_request(request_id).into_response();
    }

    if max_tokens > model.config.scheduler.max_request_output_tokens
        || prompt.len() as u32 + max_tokens > model.config.max_model_len
    {
        return ApiError::too_large(request_id).into_response();
    }

    if request.stream && !model.worker.capabilities().streaming {
        return ApiError::unsupported_capability(request_id).into_response();
    }

    let (event_tx, mut events) =
        mpsc::channel(model.config.admission.client_buffer_capacity.max(1));
    let job = Arc::new(Job {
        public_id: request_id.clone(),
        received_at: Instant::now(),
        enqueued_at: Instant::now(),
        prompt,
        max_tokens,
        temperature: request.temperature,
        top_p: request.top_p,
        seed: request.seed,
        event_tx,
        cancel: CancelSignal::default(),
        metrics: model.metrics.clone(),
    });

    if model.queue.submit(job.clone()).is_err() {
        model.metrics.record_outcome("rejected");
        model.metrics.record_error("queue_full");
        return ApiError::queue_full(request_id).into_response();
    }

    let mut guard = JobGuard::new(model.queue.clone(), job.clone());
    let queue_timeout = Duration::from_millis(model.config.admission.queue_timeout_ms);
    let first = match timeout(queue_timeout, events.recv()).await {
        Ok(first) => first,
        Err(_) => {
            model.queue.cancel_job(&job);
            model.metrics.record_outcome("timed_out");
            model.metrics.record_error("queue_timeout");
            return ApiError::queue_timeout(request_id).into_response();
        }
    };

    match first {
        Some(JobEvent::Started) => {}
        Some(JobEvent::Error { code, .. }) => {
            guard.disarm();
            return ApiError::from_worker(&code, request_id).into_response();
        }
        Some(JobEvent::Cancelled { .. }) => {
            guard.disarm();
            return ApiError::from_worker("server_shutting_down", request_id).into_response();
        }
        Some(JobEvent::Finished {
            finish_reason,
            prompt_tokens,
            completion_tokens,
        }) => {
            guard.disarm();
            return completion_response(
                request_id,
                &model,
                String::new(),
                finish_reason,
                Usage {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens: prompt_tokens + completion_tokens,
                },
            );
        }
        Some(JobEvent::Token { .. }) => {
            guard.disarm();
            return ApiError::internal(request_id).into_response();
        }
        None => {
            guard.disarm();
            return ApiError::internal(request_id).into_response();
        }
    }

    if request.stream {
        let state = SseState::new(
            events,
            guard,
            request_id,
            model.config.id.clone(),
            model.metrics.clone(),
            Instant::now(),
        );
        let stream = stream::unfold(state, |mut state| async move {
            state
                .next_event()
                .await
                .map(|event| (Ok::<_, Infallible>(event), state))
        });
        return Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response();
    }

    let mut timing = TokenTiming::new(model.metrics.clone(), job.received_at);
    let mut text = String::new();

    loop {
        match events.recv().await {
            Some(JobEvent::Started) => {}
            Some(JobEvent::Token { text: delta, .. }) => {
                timing.observe(&delta);
                text.push_str(&delta);
            }
            Some(JobEvent::Finished {
                finish_reason,
                prompt_tokens,
                completion_tokens,
            }) => {
                guard.disarm();
                return completion_response(
                    request_id,
                    &model,
                    text,
                    finish_reason,
                    Usage {
                        prompt_tokens,
                        completion_tokens,
                        total_tokens: prompt_tokens + completion_tokens,
                    },
                );
            }
            Some(JobEvent::Cancelled { .. }) => {
                guard.disarm();
                return ApiError::from_worker("server_shutting_down", request_id).into_response();
            }
            Some(JobEvent::Error { code, .. }) => {
                guard.disarm();
                return ApiError::from_worker(&code, request_id).into_response();
            }
            None => {
                guard.disarm();
                return ApiError::internal(request_id).into_response();
            }
        }
    }
}

fn completion_response(
    request_id: String,
    model: &Arc<ModelRuntime>,
    text: String,
    finish_reason: String,
    usage: Usage,
) -> Response {
    (
        StatusCode::OK,
        Json(CompletionResponse {
            id: request_id,
            object: "text_completion",
            created: unix_now(),
            model: model.config.id.clone(),
            choices: vec![Choice {
                index: 0,
                text,
                finish_reason,
            }],
            usage,
        }),
    )
        .into_response()
}

struct TokenTiming {
    metrics: Arc<ModelMetrics>,
    received_at: Instant,
    first_text: bool,
    last_text_at: Option<Instant>,
}

impl TokenTiming {
    fn new(metrics: Arc<ModelMetrics>, received_at: Instant) -> Self {
        Self {
            metrics,
            received_at,
            first_text: true,
            last_text_at: None,
        }
    }

    fn observe(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }

        let now = Instant::now();
        if self.first_text {
            self.metrics.observe_ttft(now - self.received_at);
            self.first_text = false;
        } else if let Some(previous) = self.last_text_at {
            self.metrics.observe_inter_token(now - previous);
        }
        self.last_text_at = Some(now);
    }
}

struct SseState {
    events: mpsc::Receiver<JobEvent>,
    guard: JobGuard,
    request_id: String,
    model: String,
    created: u64,
    sequence: u64,
    timing: TokenTiming,
    terminal_pending: bool,
    done: bool,
}

impl SseState {
    fn new(
        events: mpsc::Receiver<JobEvent>,
        guard: JobGuard,
        request_id: String,
        model: String,
        metrics: Arc<ModelMetrics>,
        received_at: Instant,
    ) -> Self {
        Self {
            events,
            guard,
            request_id,
            model,
            created: unix_now(),
            sequence: 0,
            timing: TokenTiming::new(metrics, received_at),
            terminal_pending: false,
            done: false,
        }
    }

    async fn next_event(&mut self) -> Option<Event> {
        loop {
            if self.done {
                return None;
            }
            if self.terminal_pending {
                self.done = true;
                return Some(Event::default().data("[DONE]"));
            }

            let event = match self.events.recv().await {
                Some(event) => event,
                None => {
                    self.guard.disarm();
                    self.terminal_pending = true;
                    return Some(self.error_event("internal_error", "The request failed."));
                }
            };

            match event {
                JobEvent::Started => {}
                JobEvent::Token { token_id, text, .. } => {
                    self.timing.observe(&text);
                    self.sequence += 1;
                    let payload = json!({
                        "id": self.request_id,
                        "object": "text_completion.chunk",
                        "created": self.created,
                        "model": self.model,
                        "sequence": self.sequence,
                        "choices": [{
                            "index": 0,
                            "delta": {"text": text, "token_id": token_id},
                            "finish_reason": null,
                        }],
                    });
                    return Some(Event::default().data(payload.to_string()));
                }
                JobEvent::Finished {
                    finish_reason,
                    prompt_tokens,
                    completion_tokens,
                } => {
                    self.guard.disarm();
                    self.sequence += 1;
                    let payload = self.terminal_payload(
                        &finish_reason,
                        Usage {
                            prompt_tokens,
                            completion_tokens,
                            total_tokens: prompt_tokens + completion_tokens,
                        },
                    );
                    self.terminal_pending = true;
                    return Some(Event::default().data(payload));
                }
                JobEvent::Cancelled { .. } => {
                    self.guard.disarm();
                    self.sequence += 1;
                    let payload = self.terminal_payload(
                        "cancelled",
                        Usage {
                            prompt_tokens: 0,
                            completion_tokens: 0,
                            total_tokens: 0,
                        },
                    );
                    self.terminal_pending = true;
                    return Some(Event::default().data(payload));
                }
                JobEvent::Error { code, .. } => {
                    self.guard.disarm();
                    self.terminal_pending = true;
                    let error = ApiError::from_worker(&code, self.request_id.clone());
                    return Some(self.error_event(error.code, error.message));
                }
            }
        }
    }

    fn terminal_payload(&self, finish_reason: &str, usage: Usage) -> String {
        json!({
            "id": self.request_id,
            "object": "text_completion.chunk",
            "created": self.created,
            "model": self.model,
            "sequence": self.sequence,
            "choices": [{
                "index": 0,
                "delta": {"text": ""},
                "finish_reason": finish_reason,
            }],
            "usage": {
                "prompt_tokens": usage.prompt_tokens,
                "completion_tokens": usage.completion_tokens,
                "total_tokens": usage.total_tokens,
            },
        })
        .to_string()
    }

    fn error_event(&self, code: &str, message: &str) -> Event {
        Event::default().data(
            json!({
                "id": self.request_id,
                "model": self.model,
                "error": {"code": code, "message": message},
            })
            .to_string(),
        )
    }
}

fn public_request_id() -> String {
    format!("req_{}", Uuid::new_v4().simple())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub async fn serve(config_path: impl AsRef<std::path::Path>) -> Result<(), ServeError> {
    let config = Config::load(config_path)?;
    let listen: std::net::SocketAddr = config
        .server
        .listen
        .parse()
        .map_err(|_| ServeError::InvalidListen)?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let registry = ModelRegistry::start(&config, shutdown_rx.clone())
        .await
        .map_err(|_| ServeError::DuplicateModel)?;

    let state = Arc::new(AppState {
        registry: registry.clone(),
        shutdown: shutdown_rx.clone(),
    });
    let listener = TcpListener::bind(listen).await?;
    let app = build_router(state);
    let server = axum::serve(listener, app).with_graceful_shutdown(wait_for_shutdown(shutdown_rx));
    let mut server_task = tokio::spawn(async move { server.await });

    info!(address = %listen, "batchwright listening");
    wait_for_signal().await;
    let _ = shutdown_tx.send(true);

    let grace = Duration::from_millis(config.server.shutdown_grace_ms);

    match timeout(shutdown_timeout(grace), &mut server_task).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => {
            registry.shutdown_workers(grace).await;
            return Err(ServeError::ServerTask(error.to_string()));
        }
        Ok(Err(error)) => {
            registry.shutdown_workers(grace).await;
            return Err(ServeError::ServerTask(error.to_string()));
        }
        Err(_) => {
            warn!("server shutdown grace expired; aborting HTTP task");
            server_task.abort();
        }
    }

    registry
        .shutdown_workers(grace + Duration::from_secs(1))
        .await;
    Ok(())
}
