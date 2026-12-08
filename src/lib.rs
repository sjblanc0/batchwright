//! Batchwright is a single-node, multi-model inference server.
//!
//! Phase 0 exposes package metadata only. Serving and model execution are not
//! implemented yet.

/// The Batchwright package version.
pub const VERSION: &str = "0.1.0";

/// A short description used by the command-line interface.
pub const DESCRIPTION: &str =
    "Batchwright inference server bootstrap. Serving is not implemented yet.";

pub use batchwright_capnp;

pub mod rpc;
