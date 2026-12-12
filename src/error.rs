//! Stable HTTP error envelopes.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: &'static str,
    pub request_id: String,
}

impl ApiError {
    pub fn new(
        status: StatusCode,
        code: &'static str,
        message: &'static str,
        request_id: impl Into<String>,
    ) -> Self {
        Self {
            status,
            code,
            message,
            request_id: request_id.into(),
        }
    }

    pub fn from_worker(code: &str, request_id: String) -> Self {
        let (status, stable_code, message) = match code {
            "context_length_exceeded" => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                "The prompt or requested output exceeds the selected model's limits.",
            ),
            "empty_prompt" | "invalid_max_tokens" | "invalid_sampling" => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_request",
                "The request is invalid.",
            ),
            "model_mismatch" | "not_ready" | "model_load_failed" | "worker_unavailable" => (
                StatusCode::SERVICE_UNAVAILABLE,
                "model_not_ready",
                "The selected model is not ready.",
            ),
            "server_shutting_down" => (
                StatusCode::SERVICE_UNAVAILABLE,
                "server_shutting_down",
                "The server is shutting down.",
            ),
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "The request failed.",
            ),
        };

        Self::new(status, stable_code, message, request_id)
    }

    pub fn queue_full(request_id: String) -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "queue_full",
            "The selected model's queue is full.",
            request_id,
        )
    }

    pub fn queue_timeout(request_id: String) -> Self {
        Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "queue_timeout",
            "The selected model's queue deadline expired.",
            request_id,
        )
    }

    pub fn not_found(request_id: String) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "model_not_found",
            "The selected model is not configured.",
            request_id,
        )
    }

    pub fn not_ready(request_id: String) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "model_not_ready",
            "The selected model is not ready.",
            request_id,
        )
    }

    pub fn unsupported_capability(request_id: String) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unsupported_capability",
            "The selected model does not support this request mode.",
            request_id,
        )
    }

    pub fn invalid_request(request_id: String) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
            "The request is invalid.",
            request_id,
        )
    }

    pub fn bad_json(request_id: String) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "The request body is not valid JSON.",
            request_id,
        )
    }

    pub fn missing_required(request_id: String) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "The request is missing a required field.",
            request_id,
        )
    }

    pub fn too_large(request_id: String) -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
            "The prompt or requested output exceeds the selected model's limits.",
            request_id,
        )
    }

    pub fn shutting_down(request_id: String) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_shutting_down",
            "The server is shutting down.",
            request_id,
        )
    }

    pub fn internal(request_id: String) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "The request failed.",
            request_id,
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": {
                    "code": self.code,
                    "message": self.message,
                    "request_id": self.request_id,
                }
            })),
        )
            .into_response()
    }
}

#[derive(Debug, Error)]
pub enum ServeError {
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
    #[error("invalid listen address")]
    InvalidListen,
    #[error("server bind failed: {0}")]
    Bind(#[from] std::io::Error),
    #[error("duplicate model id")]
    DuplicateModel,
    #[error("server task failed: {0}")]
    ServerTask(String),
}
