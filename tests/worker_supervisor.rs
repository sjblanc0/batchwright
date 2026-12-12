use std::path::{Path, PathBuf};
use std::time::Duration;

use batchwright::worker::{
    GenerationParams, RemoteWorkerSpec, WorkerEvent, WorkerHandle, WorkerSpec, WorkerStatus,
};
use tempfile::TempDir;

fn runfile_path(path: &str) -> PathBuf {
    let srcdir = std::env::var("TEST_SRCDIR").expect("TEST_SRCDIR");
    let workspace = std::env::var("TEST_WORKSPACE").expect("TEST_WORKSPACE");
    PathBuf::from(srcdir).join(workspace).join(path)
}

fn fake_worker_path() -> PathBuf {
    runfile_path("tests/fixtures/fake_worker")
}

fn spec(model_id: &str, args: &[&str]) -> (WorkerSpec, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut command = vec![fake_worker_path().to_string_lossy().into_owned()];
    command.extend(args.iter().map(|arg| arg.to_string()));
    (
        WorkerSpec {
            command: Some(command),
            endpoint: None,
            model_id: model_id.to_string(),
            max_model_len: 128,
            startup_timeout: Duration::from_millis(500),
            shutdown_grace: Duration::from_millis(500),
            max_rpc_frame_bytes: 1_048_576,
            event_buffer_capacity: 16,
        },
        dir,
    )
}

fn params(prompt: &str, max_tokens: u32) -> GenerationParams {
    GenerationParams {
        prompt: prompt.to_string(),
        max_tokens,
        temperature: 0.0,
        top_p: 1.0,
        seed: None,
    }
}

async fn wait_stopped(handle: &WorkerHandle, wait: Duration) -> WorkerStatus {
    let mut receiver = handle.status_receiver();
    let deadline = tokio::time::sleep(wait);
    tokio::pin!(deadline);
    loop {
        let status = receiver.borrow().clone();
        if status.stopped {
            return status;
        }
        tokio::select! {
            _ = &mut deadline => return receiver.borrow().clone(),
            changed = receiver.changed() => {
                if changed.is_err() {
                    return receiver.borrow().clone();
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ready_and_generation() {
    let (spec, _dir) = spec("alpha", &["--token-delay-ms", "0"]);
    let handle = WorkerHandle::spawn(spec).await;
    let status = handle.wait_ready(Duration::from_secs(2)).await;
    assert!(status.ready, "{status:?}");
    assert_eq!(status.metadata.unwrap().model_id, "alpha");

    let mut session = handle.start_generation(params("hello", 3)).await.unwrap();
    let mut tokens = Vec::new();
    let mut terminal = None;
    while let Some(event) = session.events.recv().await {
        match event {
            WorkerEvent::Token { text, .. } => tokens.push(text),
            other => {
                terminal = Some(other);
                break;
            }
        }
    }
    assert_eq!(tokens, vec!["alpha:0", "alpha:1", "alpha:2"]);
    assert!(matches!(
        terminal,
        Some(WorkerEvent::Finished {
            completion_tokens: 3,
            ..
        })
    ));

    assert!(handle.shutdown(Duration::from_secs(2)).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_produces_one_terminal_event() {
    let (spec, _dir) = spec("alpha", &["--slow-token-delay-ms", "100"]);
    let handle = WorkerHandle::spawn(spec).await;
    assert!(handle.wait_ready(Duration::from_secs(2)).await.ready);

    let mut session = handle.start_generation(params("slow", 20)).await.unwrap();
    let first = session.events.recv().await.unwrap();
    assert!(matches!(first, WorkerEvent::Token { .. }));
    session.cancel().await;

    let mut terminal = None;
    while let Some(event) = session.events.recv().await {
        if !matches!(event, WorkerEvent::Token { .. }) {
            terminal = Some(event);
            break;
        }
    }
    assert!(matches!(terminal, Some(WorkerEvent::Cancelled { .. })));

    assert!(handle.shutdown(Duration::from_secs(2)).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_crash_marks_unready_and_fails_request() {
    let (spec, _dir) = spec("alpha", &["--crash-on-prompt", "crash"]);
    let handle = WorkerHandle::spawn(spec).await;
    assert!(handle.wait_ready(Duration::from_secs(2)).await.ready);

    let mut session = handle
        .start_generation(params("please crash", 10))
        .await
        .unwrap();
    let mut saw_error = false;
    while let Some(event) = session.events.recv().await {
        if matches!(event, WorkerEvent::Error { .. }) {
            saw_error = true;
            break;
        }
    }
    assert!(saw_error);

    let status = wait_stopped(&handle, Duration::from_secs(2)).await;
    assert!(status.stopped);
    assert!(!status.ready);
    assert!(status.error.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_frame_marks_unready() {
    let (spec, _dir) = spec("alpha", &["--malformed-after-ready"]);
    let handle = WorkerHandle::spawn(spec).await;

    let status = wait_stopped(&handle, Duration::from_secs(2)).await;
    assert!(status.stopped);
    assert!(status.error.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_timeout_marks_unready() {
    let (mut spec, _dir) = spec("alpha", &["--ready-delay-ms", "5000"]);
    spec.startup_timeout = Duration::from_millis(100);
    let handle = WorkerHandle::spawn(spec).await;

    let status = wait_stopped(&handle, Duration::from_secs(2)).await;
    assert!(status.stopped);
    assert!(status.error.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_workers_shutdown_independently() {
    let marker_dir = tempfile::tempdir().unwrap();
    let marker = marker_dir.path().to_string_lossy().into_owned();
    let (alpha_spec, _alpha_dir) = spec(
        "alpha",
        &["--shutdown-dir", marker.as_str(), "--token-delay-ms", "0"],
    );
    let (mut beta_spec, _beta_dir) = spec(
        "slow-beta",
        &["--shutdown-dir", marker.as_str(), "--token-delay-ms", "0"],
    );
    beta_spec.startup_timeout = Duration::from_secs(2);
    let alpha = WorkerHandle::spawn(alpha_spec).await;
    let beta = WorkerHandle::spawn(beta_spec).await;
    assert!(alpha.wait_ready(Duration::from_secs(2)).await.ready);
    assert!(beta.wait_ready(Duration::from_secs(3)).await.ready);

    assert!(alpha.shutdown(Duration::from_secs(2)).await);
    assert!(beta.shutdown(Duration::from_secs(2)).await);

    assert!(Path::new(&marker).join("alpha.shutdown").exists());
    assert!(Path::new(&marker).join("slow_beta.shutdown").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_worker_over_tcp() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);

    let mut child = tokio::process::Command::new(fake_worker_path())
        .arg("--listen")
        .arg(address.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let spec = WorkerSpec {
        command: None,
        endpoint: Some(RemoteWorkerSpec {
            host: "127.0.0.1".into(),
            port: address.port(),
            connect_timeout: Duration::from_secs(2),
            auth_token: None,
            tls: None,
        }),
        model_id: "alpha".into(),
        max_model_len: 128,
        startup_timeout: Duration::from_secs(2),
        shutdown_grace: Duration::from_secs(1),
        max_rpc_frame_bytes: 1_048_576,
        event_buffer_capacity: 16,
    };
    let handle = WorkerHandle::spawn(spec).await;
    let status = handle.wait_ready(Duration::from_secs(2)).await;
    assert!(status.ready, "{status:?}");

    let mut session = handle.start_generation(params("hello", 2)).await.unwrap();
    let mut terminal = None;
    while let Some(event) = session.events.recv().await {
        if !matches!(event, WorkerEvent::Token { .. }) {
            terminal = Some(event);
            break;
        }
    }
    assert!(matches!(
        terminal,
        Some(WorkerEvent::Finished {
            completion_tokens: 2,
            ..
        })
    ));

    assert!(handle.shutdown(Duration::from_secs(2)).await);
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}
