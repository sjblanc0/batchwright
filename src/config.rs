//! YAML configuration parsing and validation.

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

/// Maximum accepted YAML document size before parsing.
pub const MAX_CONFIG_BYTES: u64 = 1_048_576;
/// Maximum accepted RPC frame size.
pub const MAX_RPC_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read configuration: {0}")]
    Io(#[from] std::io::Error),
    #[error("configuration is too large: {size} bytes exceeds {max} bytes")]
    TooLarge { size: u64, max: u64 },
    #[error("configuration is not valid UTF-8")]
    InvalidUtf8,
    #[error("invalid YAML: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("invalid configuration: {0}")]
    Validation(String),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub worker: WorkerConfig,
    pub models: Vec<ModelConfig>,
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let metadata = fs::metadata(path)?;
        if metadata.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::TooLarge {
                size: metadata.len(),
                max: MAX_CONFIG_BYTES,
            });
        }

        let bytes = fs::read(path)?;
        let text = String::from_utf8(bytes).map_err(|_| ConfigError::InvalidUtf8)?;
        let mut config: Config = serde_yaml_ng::from_str(&text)?;
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        config.validate(base)?;
        Ok(config)
    }

    fn validate(&mut self, base: &Path) -> Result<(), ConfigError> {
        self.server.validate()?;
        self.worker.validate()?;

        if self.models.is_empty() {
            return Err(validation("models must contain at least one entry"));
        }

        let mut seen = HashSet::new();
        for model in &mut self.models {
            model.validate(base)?;
            if !seen.insert(model.id.clone()) {
                return Err(validation(format!("duplicate model id: {}", model.id)));
            }
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub listen: String,
    pub shutdown_grace_ms: u64,
}

impl ServerConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        self.listen
            .parse::<SocketAddr>()
            .map_err(|_| validation(format!("invalid listen address: {}", self.listen)))?;
        if self.shutdown_grace_ms == 0 {
            return Err(validation("server.shutdown_grace_ms must be positive"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerConfig {
    pub command: Vec<String>,
    pub max_rpc_frame_bytes: usize,
}

impl WorkerConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        if self.command.is_empty() || self.command[0].is_empty() {
            return Err(validation(
                "worker.command must be a non-empty argument vector",
            ));
        }
        if self.max_rpc_frame_bytes == 0 || self.max_rpc_frame_bytes > MAX_RPC_FRAME_BYTES {
            return Err(validation(format!(
                "worker.max_rpc_frame_bytes must be between 1 and {MAX_RPC_FRAME_BYTES}"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    pub id: String,
    pub path: PathBuf,
    pub device: String,
    pub dtype: String,
    pub max_model_len: u32,
    pub startup_timeout_ms: u64,
    pub admission: AdmissionConfig,
    pub scheduler: SchedulerConfig,
}

impl ModelConfig {
    fn validate(&mut self, base: &Path) -> Result<(), ConfigError> {
        if !valid_model_id(&self.id) {
            return Err(validation(format!("invalid model id: {}", self.id)));
        }
        if self.max_model_len == 0 {
            return Err(validation(format!(
                "model {} max_model_len must be positive",
                self.id
            )));
        }
        if self.startup_timeout_ms == 0 {
            return Err(validation(format!(
                "model {} startup_timeout_ms must be positive",
                self.id
            )));
        }
        if !valid_device(&self.device) {
            return Err(validation(format!(
                "model {} has an invalid device: {}",
                self.id, self.device
            )));
        }
        if !matches!(self.dtype.as_str(), "float32" | "float16" | "bfloat16") {
            return Err(validation(format!(
                "model {} has an invalid dtype: {}",
                self.id, self.dtype
            )));
        }

        let candidate = if self.path.is_absolute() {
            self.path.clone()
        } else {
            base.join(&self.path)
        };
        let canonical = fs::canonicalize(&candidate).map_err(|_| {
            validation(format!(
                "model {} path does not exist: {}",
                self.id,
                candidate.display()
            ))
        })?;
        if !canonical.is_dir() {
            return Err(validation(format!(
                "model {} path is not a directory: {}",
                self.id,
                canonical.display()
            )));
        }
        self.path = canonical;

        self.admission.validate(&self.id)?;
        self.scheduler.validate(&self.id, self.max_model_len)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionConfig {
    pub max_waiting_requests: usize,
    pub queue_timeout_ms: u64,
    pub client_buffer_capacity: usize,
}

impl AdmissionConfig {
    fn validate(&self, model_id: &str) -> Result<(), ConfigError> {
        if self.max_waiting_requests == 0 {
            return Err(validation(format!(
                "model {model_id} admission.max_waiting_requests must be positive"
            )));
        }
        if self.queue_timeout_ms == 0 {
            return Err(validation(format!(
                "model {model_id} admission.queue_timeout_ms must be positive"
            )));
        }
        if self.client_buffer_capacity == 0 {
            return Err(validation(format!(
                "model {model_id} admission.client_buffer_capacity must be positive"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SchedulerMode {
    Serial,
    Batched,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulerConfig {
    pub mode: SchedulerMode,
    pub max_active_sequences: usize,
    pub max_prefill_tokens_per_iteration: u32,
    pub max_decode_tokens_per_iteration: u32,
    pub max_request_output_tokens: u32,
}

impl SchedulerConfig {
    fn validate(&self, model_id: &str, max_model_len: u32) -> Result<(), ConfigError> {
        match self.mode {
            SchedulerMode::Serial if self.max_active_sequences != 1 => {
                return Err(validation(format!(
                    "model {model_id} serial scheduler requires max_active_sequences = 1"
                )));
            }
            SchedulerMode::Batched if self.max_active_sequences < 2 => {
                return Err(validation(format!(
                    "model {model_id} batched scheduler requires max_active_sequences >= 2"
                )));
            }
            _ => {}
        }
        if self.max_prefill_tokens_per_iteration == 0
            || self.max_decode_tokens_per_iteration == 0
            || self.max_request_output_tokens == 0
        {
            return Err(validation(format!(
                "model {model_id} scheduler token budgets must be positive"
            )));
        }
        if self.max_prefill_tokens_per_iteration > max_model_len {
            return Err(validation(format!(
                "model {model_id} max_prefill_tokens_per_iteration exceeds max_model_len"
            )));
        }
        if self.max_decode_tokens_per_iteration > self.max_active_sequences as u32 {
            return Err(validation(format!(
                "model {model_id} max_decode_tokens_per_iteration exceeds max_active_sequences"
            )));
        }
        if self.max_request_output_tokens > max_model_len {
            return Err(validation(format!(
                "model {model_id} max_request_output_tokens exceeds max_model_len"
            )));
        }
        Ok(())
    }
}

fn valid_model_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    bytes[1..].iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
    })
}

fn valid_device(device: &str) -> bool {
    if device == "cpu" {
        return true;
    }
    let Some(rest) = device.strip_prefix("cuda") else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix(':')
            .is_some_and(|index| !index.is_empty() && index.chars().all(|c| c.is_ascii_digit()))
}

fn validation(message: impl Into<String>) -> ConfigError {
    ConfigError::Validation(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_id_regex() {
        assert!(valid_model_id("tiny-cpu_1.0"));
        assert!(!valid_model_id(""));
        assert!(!valid_model_id("Tiny"));
        assert!(!valid_model_id("-tiny"));
        assert!(!valid_model_id("tiny space"));
        assert!(!valid_model_id(&"a".repeat(65)));
    }

    #[test]
    fn device_forms() {
        assert!(valid_device("cpu"));
        assert!(valid_device("cuda"));
        assert!(valid_device("cuda:0"));
        assert!(!valid_device("cuda:"));
        assert!(!valid_device("gpu"));
    }
}
