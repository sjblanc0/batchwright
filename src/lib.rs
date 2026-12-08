//! Batchwright is a single-node, multi-model inference server.
//!
//! Phase 0 exposes package metadata only. Serving and model execution are not
//! implemented yet.

/// The Batchwright package version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A short description used by the command-line interface.
pub const DESCRIPTION: &str =
    "Batchwright inference server bootstrap. Serving is not implemented yet.";

#[allow(clippy::all)]
pub mod batchwright_capnp {
    include!(concat!(env!("OUT_DIR"), "/batchwright_capnp.rs"));
}

pub mod rpc;
