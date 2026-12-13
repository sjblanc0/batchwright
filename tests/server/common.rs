use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use reqwest::{Client, Response, StatusCode};
use serde_json::json;
use tempfile::TempDir;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStderr, Command};

pub fn runfile_path(path: &str) -> PathBuf {
    let srcdir = std::env::var("TEST_SRCDIR").expect("TEST_SRCDIR");
    let workspace = std::env::var("TEST_WORKSPACE").expect("TEST_WORKSPACE");
    PathBuf::from(srcdir).join(workspace).join(path)
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

pub struct TestServer {
    base: String,
    client: Client,
    markers: PathBuf,
    child: Option<Child>,
    stderr: Option<ChildStderr>,
    _dir: TempDir,
}

impl TestServer {
    pub async fn start() -> Self {
        let fake_worker = runfile_path("tests/fixtures/fake_worker");
        let server_binary = runfile_path("src/batchwright");
        let dir = tempfile::tempdir().unwrap();
        let markers = dir.path().join("markers");
        fs::create_dir_all(&markers).unwrap();
        let port = free_port();
        let command = vec![
            fake_worker.to_string_lossy().into_owned(),
            "--shutdown-dir".to_string(),
            markers.to_string_lossy().into_owned(),
            "--ready-delay-ms".to_string(),
            "1200".to_string(),
            "--token-delay-ms".to_string(),
            "0".to_string(),
            "--slow-token-delay-ms".to_string(),
            "100".to_string(),
        ];

        let model = |id: &str, worker: &str, max_waiting: usize| {
            json!({
                "id": id,
                "worker": worker,
                "max_model_len": 128,
                "startup_timeout_ms": 4000,
                "admission": {
                    "max_waiting_requests": max_waiting,
                    "queue_timeout_ms": 1000,
                    "client_buffer_capacity": 8,
                },
                "scheduler": {
                    "mode": "serial",
                    "max_active_sequences": 1,
                    "max_prefill_tokens_per_iteration": 32,
                    "max_decode_tokens_per_iteration": 1,
                    "max_request_output_tokens": 16,
                },
            })
        };
        let config = json!({
            "server": {
                "listen": format!("127.0.0.1:{port}"),
                "shutdown_grace_ms": 1500,
            },
            "workers": {
                "alpha-worker": {
                    "type": "native",
                    "command": command.clone(),
                    "max_rpc_frame_bytes": 1048576,
                },
                "beta-worker": {
                    "type": "native",
                    "command": command,
                    "max_rpc_frame_bytes": 1048576,
                },
            },
            "models": [
                model("alpha", "alpha-worker", 4),
                model("slow-beta", "beta-worker", 1),
            ],
        });

        let config_path = dir.path().join("batchwright.json");
        fs::write(&config_path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();

        let mut child = Command::new(server_binary)
            .arg("serve")
            .arg("--config")
            .arg(&config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn batchwright server");
        let stderr = child.stderr.take();
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let server = Self {
            base: format!("http://127.0.0.1:{port}"),
            client,
            markers,
            child: Some(child),
            stderr,
            _dir: dir,
        };
        server.wait_health().await;
        server
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn client(&self) -> Client {
        self.client.clone()
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    pub fn marker_path(&self, model: &str) -> PathBuf {
        let safe_model = model
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect::<String>();
        self.markers.join(format!("{safe_model}.shutdown"))
    }

    async fn wait_health(&self) {
        for _ in 0..100 {
            if let Ok(response) = self.client.get(self.url("/healthz")).send().await {
                if response.status().is_success() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("server did not become healthy");
    }

    pub async fn wait_model_ready(&self, model: &str) {
        for _ in 0..100 {
            if let Ok(response) = self
                .client
                .get(self.url(&format!("/readyz?model={model}")))
                .send()
                .await
            {
                if response.status() == StatusCode::OK {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("model {model} did not become ready");
    }

    pub async fn stop(&mut self) -> (Option<i32>, String) {
        let Some(mut child) = self.child.take() else {
            return (None, String::new());
        };
        let pid = child.id().expect("server pid") as i32;
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }

        let status = match tokio::time::timeout(Duration::from_secs(8), child.wait()).await {
            Ok(Ok(status)) => Some(status.code()),
            _ => {
                child.kill().await.ok();
                None
            }
        };

        let mut stderr = String::new();
        if let Some(mut stream) = self.stderr.take() {
            let _ = stream.read_to_string(&mut stderr).await;
        }
        (status.flatten(), stderr)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            child.start_kill().ok();
        }
    }
}

pub async fn completion(
    client: &Client,
    base: &str,
    model: &str,
    prompt: &str,
    max_tokens: u32,
    stream: bool,
) -> Response {
    client
        .post(format!("{base}/v1/completions"))
        .json(&json!({
            "model": model,
            "prompt": prompt,
            "max_tokens": max_tokens,
            "temperature": 0,
            "top_p": 1,
            "stream": stream,
        }))
        .send()
        .await
        .expect("completion request")
}

pub async fn sse_data(response: Response) -> Vec<String> {
    let text = response.text().await.expect("SSE body");
    text.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(str::to_string)
        .collect()
}
