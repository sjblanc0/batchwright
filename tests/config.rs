use std::fs;

use batchwright::config::{Config, ConfigError, MAX_CONFIG_BYTES};
use tempfile::TempDir;

fn valid_yaml() -> String {
    r#"
server:
  listen: 127.0.0.1:0
  shutdown_grace_ms: 1000
worker:
  command: ["/bin/true"]
  max_rpc_frame_bytes: 1048576
models:
  - id: alpha
    path: models/alpha
    device: cpu
    dtype: float32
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
    fs::create_dir_all(dir.path().join("models/alpha")).unwrap();
    let path = dir.path().join("batchwright.yaml");
    fs::write(&path, valid_yaml()).unwrap();
    (dir, path)
}

#[test]
fn valid_config_loads_and_resolves_relative_paths() {
    let (dir, path) = fixture();
    let config = Config::load(&path).unwrap();
    assert_eq!(config.models.len(), 1);
    assert_eq!(
        config.models[0].path,
        fs::canonicalize(dir.path().join("models/alpha")).unwrap()
    );
    assert_eq!(config.server.listen, "127.0.0.1:0");
}

#[test]
fn unknown_fields_are_rejected() {
    let (dir, path) = fixture();
    let yaml = valid_yaml().replace(
        "    dtype: float32\n",
        "    dtype: float32\n    surprise: true\n",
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
    fs::create_dir_all(dir.path().join("models/beta")).unwrap();
    let mut yaml = valid_yaml();
    let extra = r#"
  - id: alpha
    path: models/beta
    device: cpu
    dtype: float32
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
"#;
    yaml.push_str(extra);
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
fn missing_model_directory_is_rejected() {
    let (_dir, path) = fixture();
    fs::remove_dir_all(path.parent().unwrap().join("models/alpha")).unwrap();
    assert!(Config::load(&path).is_err());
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
