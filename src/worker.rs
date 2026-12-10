//! Worker process supervision and framed RPC exchange.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capnp::message::Builder;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;
use tracing::{debug, warn};

use crate::batchwright_capnp as schema;
use crate::rpc;

const COMMAND_BUFFER: usize = 64;
const MAX_STDERR_LINE_BYTES: usize = 4096;

#[derive(Debug, Clone)]
pub struct WorkerSpec {
    pub command: Vec<String>,
    pub model_id: String,
    pub model_path: PathBuf,
    pub device: String,
    pub dtype: String,
    pub max_model_len: u32,
    pub startup_timeout: Duration,
    pub shutdown_grace: Duration,
    pub max_rpc_frame_bytes: usize,
    pub event_buffer_capacity: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyMetadata {
    pub model_id: String,
    pub device: String,
    pub dtype: String,
    pub max_model_len: u32,
    pub vocab_size: u32,
    pub eos_token_id: Option<i32>,
}

#[derive(Debug, Clone, Default)]
pub struct WorkerStatus {
    pub ready: bool,
    pub stopped: bool,
    pub metadata: Option<ReadyMetadata>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GenerationParams {
    pub prompt: String,
    pub max_tokens: u32,
    pub temperature: f32,
    pub top_p: f32,
    pub seed: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEvent {
    Token {
        request_id: u64,
        sequence_id: u64,
        token_id: i32,
        text: String,
        event_seq: u32,
    },
    Finished {
        request_id: u64,
        sequence_id: u64,
        finish_reason: String,
        prompt_tokens: u32,
        completion_tokens: u32,
    },
    Cancelled {
        request_id: u64,
        sequence_id: u64,
        reason: String,
        prompt_tokens: u32,
        completion_tokens: u32,
    },
    Error {
        request_id: u64,
        sequence_id: u64,
        code: String,
        message: String,
        fatal: bool,
    },
    StepDone {
        request_id: u64,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("worker is not ready")]
    NotReady,
    #[error("worker command channel is closed")]
    Closed,
    #[error("failed to encode worker message: {0}")]
    Encode(#[from] rpc::RpcError),
}

pub struct GenerationSession {
    pub worker_request_id: u64,
    pub events: mpsc::Receiver<WorkerEvent>,
    model_id: String,
    max_rpc_frame_bytes: usize,
    command_tx: mpsc::Sender<Vec<u8>>,
}

impl GenerationSession {
    pub async fn cancel(&self) {
        if let Ok(frame) = build_cancel_frame(
            &self.model_id,
            self.worker_request_id,
            self.max_rpc_frame_bytes,
        ) {
            let _ = self.command_tx.send(frame).await;
        }
    }
}

#[derive(Clone)]
pub struct WorkerHandle {
    spec: WorkerSpec,
    command_tx: Option<mpsc::Sender<Vec<u8>>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerEvent>>>>,
    status_rx: watch::Receiver<WorkerStatus>,
    shutdown_tx: watch::Sender<bool>,
    next_request_id: Arc<AtomicU64>,
}

impl WorkerHandle {
    pub async fn spawn(spec: WorkerSpec) -> Self {
        Self::spawn_inner(spec, None).await
    }

    pub async fn spawn_batched(spec: WorkerSpec) -> (Self, mpsc::Receiver<WorkerEvent>) {
        let capacity = spec.event_buffer_capacity.max(64);
        let (batch_tx, batch_rx) = mpsc::channel(capacity);
        (Self::spawn_inner(spec, Some(batch_tx)).await, batch_rx)
    }

    async fn spawn_inner(spec: WorkerSpec, batch_tx: Option<mpsc::Sender<WorkerEvent>>) -> Self {
        let (status_tx, status_rx) = watch::channel(WorkerStatus::default());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let next_request_id = Arc::new(AtomicU64::new(1));

        let command = spec.command[0].clone();
        let mut command = Command::new(command);
        command
            .args(&spec.command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let status = WorkerStatus {
                    ready: false,
                    stopped: true,
                    metadata: None,
                    error: Some(format!("worker spawn failed: {error}")),
                };
                let _ = status_tx.send(status);
                return Self {
                    spec,
                    command_tx: None,
                    pending,
                    status_rx,
                    shutdown_tx,
                    next_request_id,
                };
            }
        };

        let (command_tx, command_rx) = mpsc::channel(COMMAND_BUFFER);
        let handle = Self {
            spec: spec.clone(),
            command_tx: Some(command_tx.clone()),
            pending: pending.clone(),
            status_rx,
            shutdown_tx,
            next_request_id,
        };

        tokio::spawn(run_worker(
            child,
            spec,
            command_tx,
            command_rx,
            pending,
            status_tx,
            shutdown_rx,
            batch_tx,
        ));

        handle
    }

    pub fn status(&self) -> WorkerStatus {
        self.status_rx.borrow().clone()
    }

    pub fn status_receiver(&self) -> watch::Receiver<WorkerStatus> {
        self.status_rx.clone()
    }

    pub async fn wait_ready(&self, wait: Duration) -> WorkerStatus {
        let mut status_rx = self.status_rx.clone();
        let deadline = tokio::time::sleep(wait);
        tokio::pin!(deadline);

        loop {
            let current = status_rx.borrow().clone();
            if current.ready || current.stopped {
                return current;
            }
            tokio::select! {
                _ = &mut deadline => return status_rx.borrow().clone(),
                changed = status_rx.changed() => {
                    if changed.is_err() {
                        return status_rx.borrow().clone();
                    }
                }
            }
        }
    }

    pub async fn shutdown(&self, wait: Duration) -> bool {
        let _ = self.shutdown_tx.send(true);
        let mut status_rx = self.status_rx.clone();
        let deadline = tokio::time::sleep(wait);
        tokio::pin!(deadline);

        loop {
            if status_rx.borrow().stopped {
                return true;
            }
            tokio::select! {
                _ = &mut deadline => return status_rx.borrow().stopped,
                changed = status_rx.changed() => {
                    if changed.is_err() {
                        return status_rx.borrow().stopped;
                    }
                }
            }
        }
    }

    pub async fn start_generation(
        &self,
        params: GenerationParams,
    ) -> Result<GenerationSession, WorkerError> {
        let status = self.status();
        if !status.ready {
            return Err(WorkerError::NotReady);
        }
        let Some(command_tx) = self.command_tx.clone() else {
            return Err(WorkerError::Closed);
        };

        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (event_tx, event_rx) = mpsc::channel(self.spec.event_buffer_capacity);
        {
            let mut pending = self.pending.lock().expect("worker pending map poisoned");
            pending.insert(request_id, event_tx);
        }

        let frame = match build_generate_frame(
            &self.spec.model_id,
            request_id,
            &params,
            self.spec.max_rpc_frame_bytes,
        ) {
            Ok(frame) => frame,
            Err(error) => {
                self.pending
                    .lock()
                    .expect("worker pending map poisoned")
                    .remove(&request_id);
                return Err(error.into());
            }
        };

        if command_tx.send(frame).await.is_err() {
            self.pending
                .lock()
                .expect("worker pending map poisoned")
                .remove(&request_id);
            return Err(WorkerError::Closed);
        }

        Ok(GenerationSession {
            worker_request_id: request_id,
            events: event_rx,
            model_id: self.spec.model_id.clone(),
            max_rpc_frame_bytes: self.spec.max_rpc_frame_bytes,
            command_tx,
        })
    }

    pub async fn prefill(
        &self,
        command_id: u64,
        sequence_id: u64,
        params: &GenerationParams,
    ) -> Result<(), WorkerError> {
        let Some(command_tx) = self.batch_sender()? else {
            return Err(WorkerError::Closed);
        };
        let frame = build_prefill_frame(
            &self.spec.model_id,
            command_id,
            sequence_id,
            params,
            self.spec.max_rpc_frame_bytes,
        )?;
        command_tx
            .send(frame)
            .await
            .map_err(|_| WorkerError::Closed)
    }

    pub async fn decode(&self, command_id: u64, sequence_ids: &[u64]) -> Result<(), WorkerError> {
        let Some(command_tx) = self.batch_sender()? else {
            return Err(WorkerError::Closed);
        };
        let frame = build_decode_frame(
            &self.spec.model_id,
            command_id,
            sequence_ids,
            self.spec.max_rpc_frame_bytes,
        )?;
        command_tx
            .send(frame)
            .await
            .map_err(|_| WorkerError::Closed)
    }

    pub async fn cancel_sequence(&self, sequence_id: u64) {
        let Ok(Some(command_tx)) = self.batch_sender() else {
            return;
        };
        if let Ok(frame) = build_cancel_frame(
            &self.spec.model_id,
            sequence_id,
            self.spec.max_rpc_frame_bytes,
        ) {
            let _ = command_tx.send(frame).await;
        }
    }

    fn batch_sender(&self) -> Result<Option<mpsc::Sender<Vec<u8>>>, WorkerError> {
        if !self.status().ready {
            return Err(WorkerError::NotReady);
        }
        Ok(self.command_tx.clone())
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_worker(
    mut child: Child,
    spec: WorkerSpec,
    command_tx: mpsc::Sender<Vec<u8>>,
    command_rx: mpsc::Receiver<Vec<u8>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerEvent>>>>,
    status_tx: watch::Sender<WorkerStatus>,
    mut shutdown_rx: watch::Receiver<bool>,
    batch_tx: Option<mpsc::Sender<WorkerEvent>>,
) {
    let Some(stdin) = child.stdin.take() else {
        mark_failed(&status_tx, "worker stdin unavailable");
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        mark_failed(&status_tx, "worker stdout unavailable");
        return;
    };
    let stderr = child.stderr.take();

    let (ready_tx, mut ready_rx) = oneshot::channel::<Result<ReadyMetadata, String>>();
    let (failure_tx, mut failure_rx) = watch::channel::<Option<String>>(None);

    let writer = tokio::spawn(writer_task(stdin, command_rx, failure_tx.clone()));
    let reader = tokio::spawn(reader_task(
        stdout,
        spec.model_id.clone(),
        spec.max_rpc_frame_bytes,
        pending.clone(),
        batch_tx,
        ready_tx,
        failure_tx.clone(),
    ));
    let stderr_task = stderr.map(|stderr| tokio::spawn(read_stderr(stderr)));

    let hello = match build_hello_frame(&spec) {
        Ok(frame) => frame,
        Err(error) => {
            fail_pending(&pending, "worker_unavailable", &error.to_string());
            mark_failed(&status_tx, &error.to_string());
            child.kill().await.ok();
            writer.abort();
            reader.abort();
            if let Some(task) = stderr_task.as_ref() {
                task.abort();
            }
            return;
        }
    };
    if command_tx.send(hello).await.is_err() {
        fail_pending(
            &pending,
            "worker_unavailable",
            "worker command channel closed",
        );
        mark_failed(&status_tx, "worker command channel closed");
        child.kill().await.ok();
        writer.abort();
        reader.abort();
        if let Some(task) = stderr_task.as_ref() {
            task.abort();
        }
        return;
    }

    let startup_deadline = tokio::time::sleep(spec.startup_timeout);
    tokio::pin!(startup_deadline);

    loop {
        let failure = failure_rx.borrow_and_update().clone();
        if let Some(error) = failure {
            fail_pending(&pending, "worker_unavailable", &error);
            mark_failed(&status_tx, &error);
            child.kill().await.ok();
            writer.abort();
            reader.abort();
            if let Some(task) = stderr_task.as_ref() {
                task.abort();
            }
            return;
        }

        tokio::select! {
            ready = &mut ready_rx => {
                match ready {
                    Ok(Ok(metadata)) => {
                        set_ready(&status_tx, metadata);
                        break;
                    }
                    Ok(Err(error)) => {
                        fail_pending(&pending, "worker_load_failed", &error);
                        mark_failed(&status_tx, &error);
                        child.kill().await.ok();
                        writer.abort();
                        reader.abort();
                        if let Some(task) = stderr_task.as_ref() {
                            task.abort();
                        }
                        return;
                    }
                    Err(_) => {
                        fail_pending(&pending, "worker_unavailable", "worker closed before ready");
                        mark_failed(&status_tx, "worker closed before ready");
                        child.kill().await.ok();
                        writer.abort();
                        reader.abort();
                        if let Some(task) = stderr_task.as_ref() {
                            task.abort();
                        }
                        return;
                    }
                }
            }
            _ = &mut startup_deadline => {
                fail_pending(&pending, "worker_startup_timeout", "worker startup timed out");
                mark_failed(&status_tx, "worker startup timed out");
                child.kill().await.ok();
                writer.abort();
                reader.abort();
                if let Some(task) = stderr_task.as_ref() {
                    task.abort();
                }
                return;
            }
            changed = failure_rx.changed() => {
                if changed.is_err() {
                    continue;
                }
            }
            status = child.wait() => {
                let error = match status {
                    Ok(status) => format!("worker exited during startup: {status}"),
                    Err(error) => format!("worker wait failed: {error}"),
                };
                fail_pending(&pending, "worker_unavailable", &error);
                mark_stopped(&status_tx, Some(error));
                writer.abort();
                reader.abort();
                if let Some(task) = stderr_task.as_ref() {
                    task.abort();
                }
                return;
            }
            _ = shutdown_rx.changed() => {
                send_shutdown(&command_tx, &spec).await;
                wait_for_exit_or_kill(&mut child, spec.shutdown_grace).await;
                fail_pending(&pending, "worker_shutdown", "worker shut down");
                mark_stopped(&status_tx, None);
                writer.abort();
                reader.abort();
                if let Some(task) = stderr_task.as_ref() {
                    task.abort();
                }
                return;
            }
        }
    }

    loop {
        let failure = failure_rx.borrow_and_update().clone();
        if let Some(error) = failure {
            fail_pending(&pending, "worker_unavailable", &error);
            mark_failed(&status_tx, &error);
            child.kill().await.ok();
            writer.abort();
            reader.abort();
            if let Some(task) = stderr_task.as_ref() {
                task.abort();
            }
            return;
        }

        tokio::select! {
            changed = failure_rx.changed() => {
                if changed.is_err() {
                    continue;
                }
            }
            status = child.wait() => {
                let error = match status {
                    Ok(status) => format!("worker exited: {status}"),
                    Err(error) => format!("worker wait failed: {error}"),
                };
                fail_pending(&pending, "worker_unavailable", &error);
                mark_stopped(&status_tx, Some(error));
                writer.abort();
                reader.abort();
                if let Some(task) = stderr_task.as_ref() {
                    task.abort();
                }
                return;
            }
            _ = shutdown_rx.changed() => {
                send_shutdown(&command_tx, &spec).await;
                wait_for_exit_or_kill(&mut child, spec.shutdown_grace).await;
                fail_pending(&pending, "worker_shutdown", "worker shut down");
                mark_stopped(&status_tx, None);
                writer.abort();
                reader.abort();
                if let Some(task) = stderr_task.as_ref() {
                    task.abort();
                }
                return;
            }
        }
    }
}

async fn writer_task(
    mut stdin: tokio::process::ChildStdin,
    mut command_rx: mpsc::Receiver<Vec<u8>>,
    failure_tx: watch::Sender<Option<String>>,
) {
    while let Some(frame) = command_rx.recv().await {
        if let Err(error) = stdin.write_all(&frame).await {
            let _ = failure_tx.send(Some(format!("worker stdin write failed: {error}")));
            return;
        }
        if let Err(error) = stdin.flush().await {
            let _ = failure_tx.send(Some(format!("worker stdin flush failed: {error}")));
            return;
        }
    }
}

async fn reader_task(
    mut stdout: tokio::process::ChildStdout,
    model_id: String,
    max_rpc_frame_bytes: usize,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerEvent>>>>,
    batch_tx: Option<mpsc::Sender<WorkerEvent>>,
    ready_tx: oneshot::Sender<Result<ReadyMetadata, String>>,
    failure_tx: watch::Sender<Option<String>>,
) {
    let mut ready_tx = Some(ready_tx);
    loop {
        let payload = match read_frame_async(&mut stdout, max_rpc_frame_bytes).await {
            Ok(payload) => payload,
            Err(error) => {
                let _ = failure_tx.send(Some(error));
                return;
            }
        };

        let action = match parse_inbound(&payload, &model_id, max_rpc_frame_bytes) {
            Ok(action) => action,
            Err(error) => {
                let _ = failure_tx.send(Some(error));
                return;
            }
        };

        match action {
            InboundAction::Ready(metadata) => {
                let Some(sender) = ready_tx.take() else {
                    let _ = failure_tx.send(Some("duplicate worker ready message".into()));
                    return;
                };
                let _ = sender.send(Ok(metadata));
            }
            InboundAction::Token { request_id, event } => {
                if let Some(batch_tx) = batch_tx.as_ref() {
                    if batch_tx.send(event).await.is_err() {
                        return;
                    }
                } else if let Err(error) = deliver_event(&pending, request_id, event).await {
                    let _ = failure_tx.send(Some(error));
                    return;
                }
            }
            InboundAction::Terminal {
                request_id,
                event,
                fatal,
            } => {
                if let Some(batch_tx) = batch_tx.as_ref() {
                    if batch_tx.send(event).await.is_err() {
                        return;
                    }
                } else if let Err(error) = deliver_terminal_event(&pending, request_id, event).await
                {
                    let _ = failure_tx.send(Some(error));
                    return;
                }
                if fatal {
                    let _ = failure_tx.send(Some("worker sent a fatal request error".into()));
                    return;
                }
            }
            InboundAction::StepDone { request_id } => {
                let Some(batch_tx) = batch_tx.as_ref() else {
                    let _ =
                        failure_tx.send(Some("unexpected step completion in serial mode".into()));
                    return;
                };
                if batch_tx
                    .send(WorkerEvent::StepDone { request_id })
                    .await
                    .is_err()
                {
                    return;
                }
            }
            InboundAction::Bye => return,
        }
    }
}

enum InboundAction {
    Ready(ReadyMetadata),
    Token {
        request_id: u64,
        event: WorkerEvent,
    },
    Terminal {
        request_id: u64,
        event: WorkerEvent,
        fatal: bool,
    },
    StepDone {
        request_id: u64,
    },
    Bye,
}

fn parse_inbound(
    payload: &[u8],
    model_id: &str,
    max_rpc_frame_bytes: usize,
) -> Result<InboundAction, String> {
    let message = rpc::read_envelope_payload(
        payload,
        rpc::reader_options_for(max_rpc_frame_bytes),
        Some(model_id),
    )
    .map_err(|error| format!("worker RPC violation: {error}"))?;

    let envelope = message
        .get_root::<schema::envelope::Reader>()
        .map_err(|error| format!("worker envelope invalid: {error}"))?;
    let request_id = envelope.get_request_id();
    let sequence_id = envelope.get_sequence_id();
    let event_seq = envelope.get_event_seq();
    let which = envelope
        .which()
        .map_err(|error| format!("worker union invalid: {error}"))?;

    match which {
        schema::envelope::Which::Ready(ready) => {
            let ready = ready.map_err(|error| format!("worker ready invalid: {error}"))?;
            Ok(InboundAction::Ready(ready_metadata(&ready)?))
        }
        schema::envelope::Which::Token(token) => {
            let token = token.map_err(|error| format!("worker token invalid: {error}"))?;
            let text = text_field(token.get_text(), "worker token text")?;
            Ok(InboundAction::Token {
                request_id,
                event: WorkerEvent::Token {
                    request_id,
                    sequence_id,
                    token_id: token.get_token_id(),
                    text,
                    event_seq,
                },
            })
        }
        schema::envelope::Which::Finished(finished) => {
            let finished = finished.map_err(|error| format!("worker finished invalid: {error}"))?;
            let finish_reason = text_field(finished.get_finish_reason(), "worker finish reason")?;
            Ok(InboundAction::Terminal {
                request_id,
                event: WorkerEvent::Finished {
                    request_id,
                    sequence_id,
                    finish_reason,
                    prompt_tokens: finished.get_prompt_tokens(),
                    completion_tokens: finished.get_completion_tokens(),
                },
                fatal: false,
            })
        }
        schema::envelope::Which::Cancelled(cancelled) => {
            let cancelled =
                cancelled.map_err(|error| format!("worker cancelled invalid: {error}"))?;
            let reason = text_field(cancelled.get_reason(), "worker cancel reason")?;
            Ok(InboundAction::Terminal {
                request_id,
                event: WorkerEvent::Cancelled {
                    request_id,
                    sequence_id,
                    reason,
                    prompt_tokens: cancelled.get_prompt_tokens(),
                    completion_tokens: cancelled.get_completion_tokens(),
                },
                fatal: false,
            })
        }
        schema::envelope::Which::Error(error) => {
            let error = error.map_err(|error| format!("worker error invalid: {error}"))?;
            let code = text_field(error.get_code(), "worker error code")?;
            let message = text_field(error.get_message(), "worker error message")?;
            let fatal = error.get_fatal();
            Ok(InboundAction::Terminal {
                request_id,
                event: WorkerEvent::Error {
                    request_id,
                    sequence_id,
                    code,
                    message,
                    fatal,
                },
                fatal,
            })
        }
        schema::envelope::Which::StepDone(_) => Ok(InboundAction::StepDone { request_id }),
        schema::envelope::Which::Bye(_) => Ok(InboundAction::Bye),
        _ => Err("worker sent a server-only message".into()),
    }
}

async fn read_stderr(stderr: tokio::process::ChildStderr) {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) => return,
            Ok(_) => {
                if line.len() > MAX_STDERR_LINE_BYTES {
                    line.truncate(MAX_STDERR_LINE_BYTES);
                }
                let text = String::from_utf8_lossy(&line);
                debug!(target: "batchwright::worker", "{}", text.trim_end());
            }
            Err(error) => {
                warn!(target: "batchwright::worker", error = %error, "worker stderr read failed");
                return;
            }
        }
    }
}

async fn read_frame_async<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_frame_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut length = [0_u8; 4];
    reader
        .read_exact(&mut length)
        .await
        .map_err(|error| format!("worker stdout read failed: {error}"))?;
    let size = u32::from_be_bytes(length) as usize;
    if size == 0 {
        return Err("worker sent an empty frame".into());
    }
    if size > max_frame_bytes {
        return Err(format!(
            "worker frame length {size} exceeds maximum {max_frame_bytes}"
        ));
    }
    let mut payload = vec![0_u8; size];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|error| format!("worker stdout frame truncated: {error}"))?;
    Ok(payload)
}

async fn deliver_event(
    pending: &Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerEvent>>>>,
    request_id: u64,
    event: WorkerEvent,
) -> Result<(), String> {
    let sender = {
        let pending = pending.lock().expect("worker pending map poisoned");
        pending
            .get(&request_id)
            .cloned()
            .ok_or_else(|| format!("worker event for unknown request {request_id}"))?
    };
    let _ = sender.send(event).await;
    Ok(())
}

async fn deliver_terminal_event(
    pending: &Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerEvent>>>>,
    request_id: u64,
    event: WorkerEvent,
) -> Result<(), String> {
    let sender = {
        let mut pending = pending.lock().expect("worker pending map poisoned");
        pending
            .remove(&request_id)
            .ok_or_else(|| format!("worker terminal event for unknown request {request_id}"))?
    };
    let _ = sender.send(event).await;
    Ok(())
}

fn fail_pending(
    pending: &Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerEvent>>>>,
    code: &str,
    message: &str,
) {
    let pending = {
        let mut pending = pending.lock().expect("worker pending map poisoned");
        std::mem::take(&mut *pending)
    };
    for (request_id, sender) in pending {
        let _ = sender.try_send(WorkerEvent::Error {
            request_id,
            sequence_id: 0,
            code: code.to_owned(),
            message: message.to_owned(),
            fatal: true,
        });
    }
}

fn set_ready(status_tx: &watch::Sender<WorkerStatus>, metadata: ReadyMetadata) {
    let mut status = status_tx.borrow().clone();
    status.ready = true;
    status.stopped = false;
    status.error = None;
    status.metadata = Some(metadata);
    let _ = status_tx.send(status);
}

fn mark_failed(status_tx: &watch::Sender<WorkerStatus>, error: &str) {
    let mut status = status_tx.borrow().clone();
    status.ready = false;
    status.stopped = true;
    status.metadata = None;
    status.error = Some(error.to_owned());
    let _ = status_tx.send(status);
}

fn mark_stopped(status_tx: &watch::Sender<WorkerStatus>, error: Option<String>) {
    let mut status = status_tx.borrow().clone();
    status.ready = false;
    status.stopped = true;
    status.metadata = None;
    if error.is_some() {
        status.error = error;
    }
    let _ = status_tx.send(status);
}

async fn send_shutdown(command_tx: &mpsc::Sender<Vec<u8>>, spec: &WorkerSpec) {
    if let Ok(frame) = build_shutdown_frame(&spec.model_id, spec.max_rpc_frame_bytes) {
        let _ = timeout(Duration::from_millis(250), command_tx.send(frame)).await;
    }
}

async fn wait_for_exit_or_kill(child: &mut Child, grace: Duration) {
    match timeout(grace, child.wait()).await {
        Ok(Ok(_)) => {}
        _ => {
            child.kill().await.ok();
        }
    }
}

fn text_field(
    value: Result<capnp::text::Reader<'_>, capnp::Error>,
    field: &str,
) -> Result<String, String> {
    let text = value.map_err(|error| format!("{field} invalid: {error}"))?;
    text.to_string()
        .map_err(|error| format!("{field} invalid: {error}"))
}

fn ready_metadata(ready: &schema::ready::Reader<'_>) -> Result<ReadyMetadata, String> {
    let model_id = text_field(ready.get_model_id(), "worker ready model id")?;
    let device = text_field(ready.get_device(), "worker ready device")?;
    let dtype = text_field(ready.get_dtype(), "worker ready dtype")?;
    Ok(ReadyMetadata {
        model_id,
        device,
        dtype,
        max_model_len: ready.get_max_model_len(),
        vocab_size: ready.get_vocab_size(),
        eos_token_id: if ready.get_has_eos() {
            Some(ready.get_eos_token_id())
        } else {
            None
        },
    })
}

fn build_hello_frame(spec: &WorkerSpec) -> Result<Vec<u8>, rpc::RpcError> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<schema::envelope::Builder>();
        envelope.set_version(rpc::PROTOCOL_VERSION);
        envelope.set_request_id(0);
        envelope.set_sequence_id(0);
        envelope.set_event_seq(0);
        envelope.set_model_id(spec.model_id.as_str());
        let mut hello = envelope.init_hello();
        hello.set_model_path(spec.model_path.to_string_lossy().as_ref());
        hello.set_model_id(spec.model_id.as_str());
        hello.set_device(spec.device.as_str());
        hello.set_dtype(spec.dtype.as_str());
        hello.set_max_model_len(spec.max_model_len);
    }
    rpc::encode_envelope(&message, spec.max_rpc_frame_bytes)
}

fn build_generate_frame(
    model_id: &str,
    request_id: u64,
    params: &GenerationParams,
    max_rpc_frame_bytes: usize,
) -> Result<Vec<u8>, rpc::RpcError> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<schema::envelope::Builder>();
        envelope.set_version(rpc::PROTOCOL_VERSION);
        envelope.set_request_id(request_id);
        envelope.set_sequence_id(request_id);
        envelope.set_event_seq(0);
        envelope.set_model_id(model_id);
        let mut generate = envelope.init_generate();
        generate.set_prompt(params.prompt.as_str());
        generate.set_max_tokens(params.max_tokens);
        generate.set_temperature(params.temperature);
        generate.set_top_p(params.top_p);
        generate.set_has_seed(params.seed.is_some());
        generate.set_seed(params.seed.unwrap_or(0));
    }
    rpc::encode_envelope(&message, max_rpc_frame_bytes)
}

fn build_prefill_frame(
    model_id: &str,
    command_id: u64,
    sequence_id: u64,
    params: &GenerationParams,
    max_rpc_frame_bytes: usize,
) -> Result<Vec<u8>, rpc::RpcError> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<schema::envelope::Builder>();
        envelope.set_version(rpc::PROTOCOL_VERSION);
        envelope.set_request_id(command_id);
        envelope.set_sequence_id(sequence_id);
        envelope.set_event_seq(0);
        envelope.set_model_id(model_id);
        let mut prefill = envelope.init_prefill();
        prefill.set_prompt(params.prompt.as_str());
        prefill.set_max_tokens(params.max_tokens);
        prefill.set_temperature(params.temperature);
        prefill.set_top_p(params.top_p);
        prefill.set_has_seed(params.seed.is_some());
        prefill.set_seed(params.seed.unwrap_or(0));
    }
    rpc::encode_envelope(&message, max_rpc_frame_bytes)
}

fn build_decode_frame(
    model_id: &str,
    command_id: u64,
    sequence_ids: &[u64],
    max_rpc_frame_bytes: usize,
) -> Result<Vec<u8>, rpc::RpcError> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<schema::envelope::Builder>();
        envelope.set_version(rpc::PROTOCOL_VERSION);
        envelope.set_request_id(command_id);
        envelope.set_sequence_id(0);
        envelope.set_event_seq(0);
        envelope.set_model_id(model_id);
        let decode = envelope.init_decode();
        let mut ids = decode.init_sequence_ids(sequence_ids.len() as u32);
        for (index, sequence_id) in sequence_ids.iter().enumerate() {
            ids.set(index as u32, *sequence_id);
        }
    }
    rpc::encode_envelope(&message, max_rpc_frame_bytes)
}

fn build_cancel_frame(
    model_id: &str,
    request_id: u64,
    max_rpc_frame_bytes: usize,
) -> Result<Vec<u8>, rpc::RpcError> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<schema::envelope::Builder>();
        envelope.set_version(rpc::PROTOCOL_VERSION);
        envelope.set_request_id(request_id);
        envelope.set_sequence_id(request_id);
        envelope.set_event_seq(0);
        envelope.set_model_id(model_id);
        let mut cancel = envelope.init_cancel();
        cancel.set_sequence_id(request_id);
    }
    rpc::encode_envelope(&message, max_rpc_frame_bytes)
}

fn build_shutdown_frame(
    model_id: &str,
    max_rpc_frame_bytes: usize,
) -> Result<Vec<u8>, rpc::RpcError> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<schema::envelope::Builder>();
        envelope.set_version(rpc::PROTOCOL_VERSION);
        envelope.set_request_id(0);
        envelope.set_sequence_id(0);
        envelope.set_event_seq(0);
        envelope.set_model_id(model_id);
        envelope.init_shutdown();
    }
    rpc::encode_envelope(&message, max_rpc_frame_bytes)
}
