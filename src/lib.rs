//! Batchwright is a single-node, multi-model inference server.
//!
//! The server owns configuration, routing, admission, scheduling, worker
//! supervision, HTTP/SSE, and metrics. Model execution lives in the Python
//! worker.

/// The Batchwright package version.
pub const VERSION: &str = "0.1.0";

/// A short description used by the command-line interface.
pub const DESCRIPTION: &str = "Batchwright multi-model inference server.";

pub use batchwright_capnp;

pub mod admission;
pub mod api;
pub mod config;
pub mod error;
pub mod lambda_invoker;
pub mod metrics;
pub mod registry;
pub mod router;
pub mod rpc;
pub mod scheduler;
pub mod transport;

pub mod worker;
pub mod worker_contract;
pub mod worker_lambda;
pub mod worker_native;
