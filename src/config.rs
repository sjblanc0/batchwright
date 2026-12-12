//! YAML configuration parsing and validation.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::{IpAddr, SocketAddr};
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
    pub workers: BTreeMap<String, WorkerProfileConfig>,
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

        config.validate()?;
        Ok(config)
    }

    fn validate(&mut self) -> Result<(), ConfigError> {
        self.server.validate()?;

        if self.workers.is_empty() {
            return Err(validation("workers must contain at least one profile"));
        }
        for (name, profile) in &self.workers {
            if !valid_profile_name(name) {
                return Err(validation(format!("invalid worker profile name: {name}")));
            }
            profile.validate(name)?;
        }

        if self.models.is_empty() {
            return Err(validation("models must contain at least one entry"));
        }

        let mut seen_ids = HashSet::new();
        let mut used_profiles = HashSet::new();
        for model in &mut self.models {
            if !seen_ids.insert(model.id.clone()) {
                return Err(validation(format!("duplicate model id: {}", model.id)));
            }

            let Some(profile) = self.workers.get(&model.worker) else {
                return Err(validation(format!(
                    "model {} references unknown worker profile {}",
                    model.id, model.worker
                )));
            };
            let kind = profile.kind;
            model.validate(kind)?;

            if !used_profiles.insert(model.worker.clone()) {
                return Err(validation(format!(
                    "worker profile {} is referenced by more than one model; define one profile per worker",
                    model.worker
                )));
            }
        }

        for name in self.workers.keys() {
            if !used_profiles.contains(name) {
                return Err(validation(format!(
                    "worker profile {name} is not referenced by any model"
                )));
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkerType {
    Native,
    AwsLambda,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerProfileConfig {
    #[serde(rename = "type")]
    pub kind: WorkerType,
    pub command: Option<Vec<String>>,
    pub endpoint: Option<String>,
    #[serde(default = "default_connect_timeout_ms")]
    pub connect_timeout_ms: u64,
    #[serde(default = "default_request_timeout_ms")]
    pub request_timeout_ms: u64,
    pub tls: Option<TlsClientConfig>,
    pub auth_token_env: Option<String>,
    #[serde(default = "default_max_rpc_frame_bytes")]
    pub max_rpc_frame_bytes: usize,

    // Required only for the aws-lambda backend; rejected for native profiles.
    pub function_arn: Option<String>,
    pub region: Option<String>,
    pub qualifier: Option<String>,
    pub invocation_timeout_ms: Option<u64>,
    pub max_concurrency: Option<u32>,
    pub payload_limit_bytes: Option<u64>,
}

impl WorkerProfileConfig {
    fn validate(&self, name: &str) -> Result<(), ConfigError> {
        if self.max_rpc_frame_bytes == 0 || self.max_rpc_frame_bytes > MAX_RPC_FRAME_BYTES {
            return Err(validation(format!(
                "worker {name} max_rpc_frame_bytes must be between 1 and {MAX_RPC_FRAME_BYTES}"
            )));
        }

        if self.connect_timeout_ms == 0 || self.request_timeout_ms == 0 {
            return Err(validation(format!(
                "worker {name} connect_timeout_ms and request_timeout_ms must be positive"
            )));
        }

        match self.kind {
            WorkerType::Native => {
                if self.function_arn.is_some()
                    || self.region.is_some()
                    || self.qualifier.is_some()
                    || self.invocation_timeout_ms.is_some()
                    || self.max_concurrency.is_some()
                    || self.payload_limit_bytes.is_some()
                {
                    return Err(validation(format!(
                        "worker {name} is native and must not contain aws-lambda fields"
                    )));
                }

                match (&self.command, &self.endpoint) {
                    (Some(command), None) => {
                        if command.is_empty() || command[0].is_empty() {
                            return Err(validation(format!(
                                "worker {name} command must be a non-empty argument vector"
                            )));
                        }

                        if self.tls.is_some() || self.auth_token_env.is_some() {
                            return Err(validation(format!(
                                "worker {name} native stdio command must not contain TLS or auth-token settings"
                            )));
                        }
                    }
                    (None, Some(endpoint)) => {
                        let endpoint = parse_endpoint(name, endpoint)?;
                        if endpoint.scheme == EndpointScheme::Https && self.tls.is_none() {
                            return Err(validation(format!(
                                "worker {name} https endpoint requires TLS"
                            )));
                        }

                        if !is_loopback_host(&endpoint.host) {
                            if self.tls.is_none() {
                                return Err(validation(format!(
                                    "worker {name} non-loopback endpoint requires TLS"
                                )));
                            }
                            if self.auth_token_env.is_none() {
                                return Err(validation(format!(
                                    "worker {name} non-loopback endpoint requires auth_token_env"
                                )));
                            }
                        }

                        if let Some(tls) = &self.tls {
                            tls.validate(name)?;
                        }

                        if let Some(env) = &self.auth_token_env {
                            if env.is_empty() {
                                return Err(validation(format!(
                                    "worker {name} auth_token_env must not be empty"
                                )));
                            }
                        }
                    }
                    (Some(_), Some(_)) => {
                        return Err(validation(format!(
                            "worker {name} must set exactly one of command or endpoint"
                        )));
                    }
                    (None, None) => {
                        return Err(validation(format!(
                            "worker {name} must set command for stdio or endpoint for remote"
                        )));
                    }
                }
            }
            WorkerType::AwsLambda => {
                if self.command.is_some()
                    || self.endpoint.is_some()
                    || self.tls.is_some()
                    || self.auth_token_env.is_some()
                {
                    return Err(validation(format!(
                        "worker {name} is aws-lambda and must not contain native fields"
                    )));
                }

                let function_arn = self
                    .function_arn
                    .as_deref()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        validation(format!("worker {name} aws-lambda requires function_arn"))
                    })?;
                if !function_arn.starts_with("arn:") || function_arn.matches(':').count() < 5 {
                    return Err(validation(format!(
                        "worker {name} function_arn is not a valid Lambda ARN"
                    )));
                }

                if self.region.as_deref().is_none_or(str::is_empty) {
                    return Err(validation(format!(
                        "worker {name} aws-lambda requires region"
                    )));
                }

                if self.qualifier.as_deref().is_none_or(str::is_empty) {
                    return Err(validation(format!(
                        "worker {name} aws-lambda requires qualifier"
                    )));
                }

                let invocation_timeout = self.invocation_timeout_ms.ok_or_else(|| {
                    validation(format!(
                        "worker {name} aws-lambda requires invocation_timeout_ms"
                    ))
                })?;
                if invocation_timeout == 0 || invocation_timeout > 900_000 {
                    return Err(validation(format!(
                        "worker {name} invocation_timeout_ms must be between 1 and 900000"
                    )));
                }

                let max_concurrency = self.max_concurrency.ok_or_else(|| {
                    validation(format!("worker {name} aws-lambda requires max_concurrency"))
                })?;
                if max_concurrency == 0 {
                    return Err(validation(format!(
                        "worker {name} max_concurrency must be positive"
                    )));
                }

                let payload_limit = self.payload_limit_bytes.ok_or_else(|| {
                    validation(format!(
                        "worker {name} aws-lambda requires payload_limit_bytes"
                    ))
                })?;
                if payload_limit == 0 || payload_limit > 6 * 1024 * 1024 {
                    return Err(validation(format!(
                        "worker {name} payload_limit_bytes must be between 1 and 6291456"
                    )));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsClientConfig {
    pub ca_path: PathBuf,
    pub cert_path: Option<PathBuf>,
    pub key_path: Option<PathBuf>,
    pub server_name: Option<String>,
}

impl TlsClientConfig {
    fn validate(&self, name: &str) -> Result<(), ConfigError> {
        if self.ca_path.as_os_str().is_empty() {
            return Err(validation(format!(
                "worker {name} tls.ca_path must not be empty"
            )));
        }

        match (&self.cert_path, &self.key_path) {
            (Some(cert), Some(key))
                if !cert.as_os_str().is_empty() && !key.as_os_str().is_empty() => {}
            (None, None) => {}
            _ => {
                return Err(validation(format!(
                    "worker {name} tls.cert_path and tls.key_path must be set together"
                )));
            }
        }

        if let Some(server_name) = &self.server_name {
            if server_name.is_empty() {
                return Err(validation(format!(
                    "worker {name} tls.server_name must not be empty"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointScheme {
    Tcp,
    Https,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointConfig {
    pub scheme: EndpointScheme,
    pub host: String,
    pub port: u16,
}

impl WorkerProfileConfig {
    pub fn endpoint_config(&self) -> Option<EndpointConfig> {
        let endpoint = self.endpoint.as_deref()?;
        parse_endpoint("worker", endpoint).ok()
    }

    pub fn auth_token_from_env(&self) -> Option<String> {
        self.auth_token_env
            .as_ref()
            .and_then(|name| std::env::var(name).ok())
            .filter(|token| !token.is_empty())
    }
}

fn parse_endpoint(name: &str, endpoint: &str) -> Result<EndpointConfig, ConfigError> {
    let (scheme, rest) = if let Some(rest) = endpoint.strip_prefix("tcp://") {
        (EndpointScheme::Tcp, rest)
    } else if let Some(rest) = endpoint.strip_prefix("https://") {
        (EndpointScheme::Https, rest)
    } else {
        return Err(validation(format!(
            "worker {name} endpoint must use tcp:// or https://: {endpoint}"
        )));
    };

    if rest.is_empty()
        || rest.contains('/')
        || rest.contains('?')
        || rest.contains('#')
        || rest.contains('@')
    {
        return Err(validation(format!(
            "worker {name} has an invalid endpoint: {endpoint}"
        )));
    }

    let Some((host, port)) = rest.rsplit_once(':') else {
        return Err(validation(format!(
            "worker {name} endpoint is missing a port: {endpoint}"
        )));
    };
    if host.is_empty() || port.is_empty() {
        return Err(validation(format!(
            "worker {name} has an invalid endpoint: {endpoint}"
        )));
    }

    let port = port.parse::<u16>().map_err(|_| {
        validation(format!(
            "worker {name} endpoint has an invalid port: {endpoint}"
        ))
    })?;
    if port == 0 {
        return Err(validation(format!(
            "worker {name} endpoint port must be positive"
        )));
    }

    Ok(EndpointConfig {
        scheme,
        host: host.to_owned(),
        port,
    })
}

fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" {
        return true;
    }

    host.parse::<IpAddr>()
        .map(|address| address.is_loopback())
        .unwrap_or(false)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    pub id: String,
    pub worker: String,
    pub max_model_len: u32,
    pub startup_timeout_ms: u64,
    pub admission: AdmissionConfig,
    pub scheduler: SchedulerConfig,
}

impl ModelConfig {
    fn validate(&mut self, kind: WorkerType) -> Result<(), ConfigError> {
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

        self.admission.validate(&self.id)?;

        self.scheduler
            .validate_common(&self.id, self.max_model_len)?;

        match kind {
            WorkerType::Native => self.scheduler.validate_native(&self.id),
            WorkerType::AwsLambda => self.scheduler.validate_lambda(&self.id, self.max_model_len),
        }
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
    pub max_prefill_tokens_per_iteration: Option<u32>,
    pub max_decode_tokens_per_iteration: Option<u32>,
    pub max_request_output_tokens: u32,
}

impl SchedulerConfig {
    pub fn prefill_tokens(&self) -> u32 {
        self.max_prefill_tokens_per_iteration.unwrap_or(1)
    }

    pub fn decode_tokens(&self) -> u32 {
        self.max_decode_tokens_per_iteration.unwrap_or(1)
    }

    fn validate_common(&self, model_id: &str, max_model_len: u32) -> Result<(), ConfigError> {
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

        if self.max_request_output_tokens == 0 {
            return Err(validation(format!(
                "model {model_id} scheduler token budgets must be positive"
            )));
        }

        if let Some(prefill) = self.max_prefill_tokens_per_iteration {
            if prefill == 0 {
                return Err(validation(format!(
                    "model {model_id} max_prefill_tokens_per_iteration must be positive"
                )));
            }

            if prefill > max_model_len {
                return Err(validation(format!(
                    "model {model_id} max_prefill_tokens_per_iteration exceeds max_model_len"
                )));
            }
        }

        if let Some(decode) = self.max_decode_tokens_per_iteration {
            if decode == 0 {
                return Err(validation(format!(
                    "model {model_id} max_decode_tokens_per_iteration must be positive"
                )));
            }

            if decode > self.max_active_sequences as u32 {
                return Err(validation(format!(
                    "model {model_id} max_decode_tokens_per_iteration exceeds max_active_sequences"
                )));
            }
        }

        if self.max_request_output_tokens > max_model_len {
            return Err(validation(format!(
                "model {model_id} max_request_output_tokens exceeds max_model_len"
            )));
        }

        Ok(())
    }

    fn validate_native(&self, model_id: &str) -> Result<(), ConfigError> {
        if self.max_prefill_tokens_per_iteration.is_none()
            || self.max_decode_tokens_per_iteration.is_none()
        {
            return Err(validation(format!(
                "model {model_id} native scheduler requires prefill and decode token budgets"
            )));
        }

        Ok(())
    }

    fn validate_lambda(&self, model_id: &str, _max_model_len: u32) -> Result<(), ConfigError> {
        if self.mode != SchedulerMode::Serial || self.max_active_sequences != 1 {
            return Err(validation(format!(
                "model {model_id} aws-lambda requires serial scheduling with max_active_sequences = 1"
            )));
        }

        if self.max_prefill_tokens_per_iteration.is_some()
            || self.max_decode_tokens_per_iteration.is_some()
        {
            return Err(validation(format!(
                "model {model_id} aws-lambda must not set prefill or decode token budgets"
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

fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn default_connect_timeout_ms() -> u64 {
    5_000
}

fn default_request_timeout_ms() -> u64 {
    30_000
}

fn default_max_rpc_frame_bytes() -> usize {
    MAX_RPC_FRAME_BYTES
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
    fn endpoint_forms() {
        let endpoint = parse_endpoint("worker", "tcp://127.0.0.1:7000").unwrap();

        assert_eq!(endpoint.host, "127.0.0.1");
        assert_eq!(endpoint.port, 7000);
        assert_eq!(endpoint.scheme, EndpointScheme::Tcp);
        assert!(parse_endpoint("worker", "tcp://127.0.0.1").is_err());
        assert!(parse_endpoint("worker", "tcp://127.0.0.1:0").is_err());
        assert!(parse_endpoint("worker", "http://127.0.0.1:7000").is_err());
        assert!(parse_endpoint("worker", "tcp://127.0.0.1:7000/path").is_err());
        let endpoint = parse_endpoint("worker", "https://worker.internal:443").unwrap();
        assert_eq!(endpoint.scheme, EndpointScheme::Https);
        assert_eq!(endpoint.port, 443);
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("localhost"));
        assert!(!is_loopback_host("worker.internal"));
    }
}
