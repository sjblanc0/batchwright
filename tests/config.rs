use std::fs;

use batchwright::config::{Config, ConfigError, MAX_CONFIG_BYTES};
use tempfile::TempDir;

fn valid_yaml() -> String {
    r#"
server:
  listen: 127.0.0.1:0
  shutdown_grace_ms: 1000
workers:
  worker:
    type: native
    command: ["/bin/true"]
    max_rpc_frame_bytes: 1048576
models:
  - id: alpha
    worker: worker
    max_model_len: 128
    startup_timeout_ms: 1000
    admission:
      max_waiting_requests: 2
      queue_timeout_ms: 1000
      client_buffer_capacity: 8
    scheduler:
      mode: serial
      max_active_sequences: 1
      max_prefill_tokens_per_iteration: 32
      max_decode_tokens_per_iteration: 1
      max_request_output_tokens: 16
"#
    .to_string()
}

fn fixture() -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batchwright.yaml");
    fs::write(&path, valid_yaml()).unwrap();
    (dir, path)
}

#[test]
fn valid_config_loads() {
    let (_dir, path) = fixture();
    let config = Config::load(&path).unwrap();

    assert_eq!(config.models.len(), 1);
    assert_eq!(config.models[0].worker, "worker");
    assert_eq!(config.workers.len(), 1);
    assert_eq!(config.server.listen, "127.0.0.1:0");
}

#[test]
fn unknown_fields_are_rejected() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    max_model_len: 128\n",
        "    max_model_len: 128\n    surprise: true\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(matches!(
        Config::load(&path),
        Err(ConfigError::Yaml(_)) | Err(ConfigError::Validation(_))
    ));
}

#[test]
fn duplicate_mapping_keys_are_rejected() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "server:\n  listen: 127.0.0.1:0\n",
        "server:\n  listen: 127.0.0.1:0\nserver:\n  listen: 127.0.0.1:0\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn duplicate_model_ids_are_rejected() {
    let (dir, path) = fixture();
    let yaml = valid_yaml()
        .replace(
            "  worker:\n    type: native\n    command: [\"/bin/true\"]\n    max_rpc_frame_bytes: 1048576\n",
            "  worker:\n    type: native\n    command: [\"/bin/true\"]\n    max_rpc_frame_bytes: 1048576\n  second:\n    type: native\n    command: [\"/bin/true\"]\n",
        )
        .replace(
            "    max_request_output_tokens: 16\n",
            "    max_request_output_tokens: 16\n  - id: alpha\n    worker: second\n    max_model_len: 128\n    startup_timeout_ms: 1000\n    admission:\n      max_waiting_requests: 2\n      queue_timeout_ms: 1000\n      client_buffer_capacity: 8\n    scheduler:\n      mode: serial\n      max_active_sequences: 1\n      max_prefill_tokens_per_iteration: 32\n      max_decode_tokens_per_iteration: 1\n      max_request_output_tokens: 16\n",
        );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn invalid_model_id_is_rejected() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace("id: alpha", "id: Alpha");
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn unknown_worker_reference_is_rejected() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace("worker: worker", "worker: missing");
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn unused_worker_profile_is_rejected() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    max_rpc_frame_bytes: 1048576\n",
        "    max_rpc_frame_bytes: 1048576\n  unused:\n    type: native\n    command: [\"/bin/true\"]\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn one_worker_profile_per_model_is_enforced() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    max_request_output_tokens: 16\n",
        "    max_request_output_tokens: 16\n  - id: beta\n    worker: worker\n    max_model_len: 128\n    startup_timeout_ms: 1000\n    admission:\n      max_waiting_requests: 2\n      queue_timeout_ms: 1000\n      client_buffer_capacity: 8\n    scheduler:\n      mode: serial\n      max_active_sequences: 1\n      max_prefill_tokens_per_iteration: 32\n      max_decode_tokens_per_iteration: 1\n      max_request_output_tokens: 16\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn native_requires_command_or_endpoint() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace("    command: [\"/bin/true\"]\n", "");
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn native_rejects_both_command_and_endpoint() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    command: [\"/bin/true\"]\n",
        "    command: [\"/bin/true\"]\n    endpoint: tcp://127.0.0.1:7000\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn non_loopback_endpoint_requires_tls_and_auth() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    command: [\"/bin/true\"]\n",
        "    endpoint: tcp://worker.internal:7000\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn https_endpoint_requires_tls() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    command: [\"/bin/true\"]\n",
        "    endpoint: https://127.0.0.1:7000\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn https_endpoint_with_tls_is_accepted() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    command: [\"/bin/true\"]\n",
        "    endpoint: https://127.0.0.1:7000\n    tls:\n      ca_path: /tmp/ca.pem\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();
    let config = Config::load(&path).unwrap();

    assert_eq!(
        config.workers["worker"].endpoint_config().unwrap().scheme,
        batchwright::config::EndpointScheme::Https
    );
}

fn lambda_yaml() -> String {
    r#"
server:
  listen: 127.0.0.1:0
  shutdown_grace_ms: 1000
workers:
  lambda:
    type: aws-lambda
    function_arn: arn:aws:lambda:us-east-1:123456789012:function:test
    region: us-east-1
    qualifier: live
    invocation_timeout_ms: 30000
    max_concurrency: 4
    payload_limit_bytes: 262144
models:
  - id: alpha
    worker: lambda
    max_model_len: 128
    startup_timeout_ms: 1000
    admission:
      max_waiting_requests: 2
      queue_timeout_ms: 1000
      client_buffer_capacity: 8
    scheduler:
      mode: serial
      max_active_sequences: 1
      max_request_output_tokens: 16
"#
    .to_string()
}

#[test]
fn aws_lambda_profile_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batchwright.yaml");
    fs::write(&path, lambda_yaml()).unwrap();
    let config = Config::load(&path).unwrap();

    assert_eq!(
        config.workers["lambda"].kind,
        batchwright::config::WorkerType::AwsLambda
    );
}

#[test]
fn aws_lambda_rejects_batched_scheduler() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batchwright.yaml");
    let yaml = lambda_yaml().replace("mode: serial", "mode: batched");
    fs::write(&path, yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn aws_lambda_rejects_prefill_budget() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batchwright.yaml");
    let yaml = lambda_yaml().replace(
        "      max_request_output_tokens: 16",
        "      max_prefill_tokens_per_iteration: 16\n      max_request_output_tokens: 16",
    );
    fs::write(&path, yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn aws_lambda_requires_function_arn_and_limits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batchwright.yaml");
    let yaml = lambda_yaml().replace(
        "    function_arn: arn:aws:lambda:us-east-1:123456789012:function:test\n",
        "",
    );
    fs::write(&path, yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn native_requires_prefill_and_decode_budgets() {
    let (dir, path) = fixture();
    let yaml = valid_yaml()
        .replace("      max_prefill_tokens_per_iteration: 32\n", "")
        .replace("      max_decode_tokens_per_iteration: 1\n", "");
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn loopback_native_endpoint_is_accepted() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    command: [\"/bin/true\"]\n",
        "    endpoint: tcp://127.0.0.1:7000\n",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();
    let config = Config::load(&path).unwrap();
    let endpoint = config.workers["worker"].endpoint_config().unwrap();

    assert_eq!(endpoint.host, "127.0.0.1");
    assert_eq!(endpoint.port, 7000);
}

#[test]
fn non_loopback_endpoint_accepts_tls_and_auth() {
    let (dir, path) = fixture();
    let yaml = valid_yaml()
        .replace(
            "    command: [\"/bin/true\"]\n",
            "    endpoint: tcp://worker.internal:7000\n    auth_token_env: WORKER_TOKEN\n    tls:\n      ca_path: /run/secrets/ca.pem\n",
        );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_ok());
}

#[test]
fn batched_mode_is_accepted_with_multiple_sequences() {
    let (dir, path) = fixture();
    let yaml = valid_yaml()
        .replace("mode: serial", "mode: batched")
        .replace("max_active_sequences: 1", "max_active_sequences: 2");
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_ok());
}

#[test]
fn batched_mode_requires_multiple_sequences() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace("mode: serial", "mode: batched");
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn invalid_sampling_limits_are_rejected() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "max_request_output_tokens: 16",
        "max_request_output_tokens: 0",
    );
    fs::write(dir.path().join("batchwright.yaml"), yaml).unwrap();

    assert!(Config::load(&path).is_err());
}

#[test]
fn oversized_config_is_rejected_before_parsing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batchwright.yaml");
    fs::write(&path, vec![b'a'; MAX_CONFIG_BYTES as usize + 1]).unwrap();

    assert!(matches!(
        Config::load(&path),
        Err(ConfigError::TooLarge { .. })
    ));
}
