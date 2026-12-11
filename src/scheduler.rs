//! Per-model serial admission scheduling.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::admission::{Job, JobEvent};
use crate::registry::ModelRuntime;
use crate::worker::{GenerationParams, WorkerEvent, WorkerEventStream, WorkerStatus};
use crate::worker_backend::WorkerRequest;

pub fn spawn(model: Arc<ModelRuntime>, shutdown_rx: watch::Receiver<bool>) {
    tokio::spawn(run_scheduler(model, shutdown_rx));
}

async fn run_scheduler(model: Arc<ModelRuntime>, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            drain_waiting(&model);
            return;
        }

        let job = tokio::select! {
            job = model.queue.next_job() => job,
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    drain_waiting(&model);
                    return;
                }
                continue;
            }
        };

        let keep_running = run_job(&model, job, &mut shutdown_rx).await;
        if !keep_running {
            drain_waiting(&model);
            return;
        }
    }
}

async fn run_job(
    model: &ModelRuntime,
    job: Arc<Job>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    job.metrics.observe_queue_wait(job.enqueued_at.elapsed());

    if job.cancel.is_cancelled() {
        let _ = job
            .event_tx
            .send(JobEvent::Cancelled {
                reason: "queue_timeout".into(),
                prompt_tokens: 0,
                completion_tokens: 0,
            })
            .await;
        job.metrics.record_outcome("cancelled");
        model.queue.finish_job(&job);
        return true;
    }

    if job.event_tx.send(JobEvent::Started).await.is_err() {
        model.queue.finish_job(&job);
        return true;
    }

    if !model.worker.status().ready {
        send_error(
            &job,
            "worker_unavailable",
            "The selected model is not ready.",
        );
        job.metrics.record_outcome("error");
        job.metrics.record_error("worker_unavailable");
        model.queue.finish_job(&job);
        return true;
    }

    let params = GenerationParams {
        prompt: job.prompt.clone(),
        max_tokens: job.max_tokens,
        temperature: job.temperature,
        top_p: job.top_p,
        seed: job.seed,
    };
    let session = match model.worker.generate(WorkerRequest { params }).await {
        Ok(session) => session,
        Err(_) => {
            send_error(
                &job,
                "worker_unavailable",
                "The selected model is not ready.",
            );
            job.metrics.record_outcome("error");
            job.metrics.record_error("worker_unavailable");
            model.queue.finish_job(&job);
            return true;
        }
    };

    let mut cancel_sent = false;
    let mut shutdown_requested = false;
    loop {
        tokio::select! {
            event = session.events.recv() => {
                match event {
                    Some(WorkerEvent::Token { token_id, text, event_seq, .. }) => {
                        if job.event_tx.send(JobEvent::Token { token_id, text, event_seq }).await.is_err()
                            && !cancel_sent
                        {
                            model.worker.cancel(session.request_id).await;
                            cancel_sent = true;
                        }
                    }
                    Some(WorkerEvent::Finished { finish_reason, prompt_tokens, completion_tokens, .. }) => {
                        job.metrics.record_outcome("finished");
                        job.metrics.record_tokens(prompt_tokens, completion_tokens);
                        job.metrics.observe_request_duration(job.received_at.elapsed());
                        let _ = job.event_tx.send(JobEvent::Finished {
                            finish_reason,
                            prompt_tokens,
                            completion_tokens,
                        }).await;
                        model.queue.finish_job(&job);
                        return !shutdown_requested;
                    }
                    Some(WorkerEvent::Cancelled { reason, prompt_tokens, completion_tokens, .. }) => {
                        job.metrics.record_outcome("cancelled");
                        job.metrics.record_tokens(prompt_tokens, completion_tokens);
                        job.metrics.observe_request_duration(job.received_at.elapsed());
                        let _ = job.event_tx.send(JobEvent::Cancelled {
                            reason,
                            prompt_tokens,
                            completion_tokens,
                        }).await;
                        model.queue.finish_job(&job);
                        return !shutdown_requested;
                    }
                    Some(WorkerEvent::Error { code, message, fatal, .. }) => {
                        job.metrics.record_outcome("error");
                        job.metrics.record_error(&code);
                        job.metrics.observe_request_duration(job.received_at.elapsed());
                        let _ = job.event_tx.send(JobEvent::Error { code, message, fatal }).await;
                        model.queue.finish_job(&job);
                        return !shutdown_requested;
                    }
                    Some(WorkerEvent::StepDone { .. }) => {}
                    None => {
                        send_error(&job, "worker_unavailable", "The selected model is not ready.");
                        job.metrics.record_outcome("error");
                        job.metrics.record_error("worker_unavailable");
                        job.metrics.observe_request_duration(job.received_at.elapsed());
                        model.queue.finish_job(&job);
                        return !shutdown_requested;
                    }
                }
            }
            _ = job.cancel.cancelled(), if !cancel_sent => {
                model.worker.cancel(session.request_id).await;
                cancel_sent = true;
            }
            changed = shutdown_rx.changed(), if !shutdown_requested => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    shutdown_requested = true;
                    if !cancel_sent {
                        model.worker.cancel(session.request_id).await;
                        cancel_sent = true;
                    }
                }
            }
        }
    }
}

fn send_error(job: &Job, code: &str, message: &str) {
    let _ = job.event_tx.try_send(JobEvent::Error {
        code: code.to_string(),
        message: message.to_string(),
        fatal: false,
    });
}

fn drain_waiting(model: &ModelRuntime) {
    for job in model.queue.drain_waiting() {
        job.metrics.record_outcome("error");
        job.metrics.record_error("server_shutting_down");
        let _ = job.event_tx.try_send(JobEvent::Error {
            code: "server_shutting_down".to_string(),
            message: "The server is shutting down.".to_string(),
            fatal: false,
        });
        job.cancel.cancel();
    }
}

// Batched per-model scheduler.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepOutcome {
    Continue,
    Shutdown,
    Failed,
}

struct ActiveBatchJob {
    job: Arc<Job>,
    prompt_tokens: u32,
    completion_tokens: u32,
}

#[derive(Default)]
struct BatchState {
    active: BTreeMap<u64, ActiveBatchJob>,
    decode_order: VecDeque<u64>,
    next_sequence_id: u64,
    next_decode_id: u64,
}

pub fn spawn_batched(model: Arc<ModelRuntime>, shutdown_rx: watch::Receiver<bool>) {
    tokio::spawn(run_batched(model, shutdown_rx));
}

async fn run_batched(model: Arc<ModelRuntime>, mut shutdown_rx: watch::Receiver<bool>) {
    let mut status_rx = model.worker.status_receiver();
    let events = model
        .stateful_worker
        .as_ref()
        .expect("batched scheduler requires a stateful worker")
        .events();

    loop {
        let status = status_rx.borrow().clone();
        if status.ready {
            break;
        }
        if status.stopped {
            drain_waiting(&model);
            return;
        }
        tokio::select! {
            changed = status_rx.changed() => {
                if changed.is_err() {
                    drain_waiting(&model);
                    return;
                }
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    drain_waiting(&model);
                    return;
                }
            }
        }
    }

    let mut state = BatchState {
        next_sequence_id: 1,
        next_decode_id: 1,
        ..BatchState::default()
    };

    loop {
        if *shutdown_rx.borrow() {
            cancel_all_active(&model, &mut state).await;
            drain_waiting(&model);
            return;
        }
        let status = status_rx.borrow().clone();
        if status.stopped || !status.ready {
            fail_all_active(&model, &mut state, "worker_unavailable").await;
            drain_waiting(&model);
            return;
        }

        if !admit_and_prefill(
            &model,
            &mut state,
            &events,
            &mut status_rx,
            &mut shutdown_rx,
        )
        .await
        {
            drain_waiting(&model);
            return;
        }

        if state.active.is_empty() {
            if model.queue.waiting_len() > 0 {
                continue;
            }
            tokio::select! {
                _ = model.queue.notified() => continue,
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        drain_waiting(&model);
                        return;
                    }
                }
                changed = status_rx.changed() => {
                    if changed.is_err() {
                        drain_waiting(&model);
                        return;
                    }
                }
            }
            continue;
        }

        let max_decode = model
            .config
            .scheduler
            .max_decode_tokens_per_iteration
            .max(1) as usize;
        let selected = select_decode_ids(&mut state, max_decode);
        if selected.is_empty() {
            continue;
        }
        let command_id = state.next_decode_id;
        state.next_decode_id = state.next_decode_id.wrapping_add(1);
        model.metrics.record_batch_size(selected.len() as u64);
        let started = Instant::now();
        let stateful = model
            .stateful_worker
            .as_ref()
            .expect("batched scheduler requires a stateful worker");
        if stateful.decode(command_id, &selected).await.is_err() {
            fail_all_active(&model, &mut state, "worker_unavailable").await;
            drain_waiting(&model);
            return;
        }
        let outcome = await_step(
            &model,
            &mut state,
            &events,
            &mut status_rx,
            &mut shutdown_rx,
            command_id,
        )
        .await;
        model.metrics.observe_decode_duration(started.elapsed());
        for sequence_id in selected {
            if state.active.contains_key(&sequence_id) {
                state.decode_order.push_back(sequence_id);
            }
        }
        match outcome {
            StepOutcome::Continue => {}
            StepOutcome::Shutdown | StepOutcome::Failed => {
                drain_waiting(&model);
                return;
            }
        }
    }
}

async fn admit_and_prefill(
    model: &ModelRuntime,
    state: &mut BatchState,
    events: &WorkerEventStream,
    status_rx: &mut watch::Receiver<WorkerStatus>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    let max_active = model.config.scheduler.max_active_sequences.max(1);
    let max_prefill = model.config.scheduler.max_prefill_tokens_per_iteration as usize;
    let mut used = 0_usize;

    while state.active.len() < max_active {
        let Some(job) = model.queue.take_waiting() else {
            break;
        };
        if job.cancel.is_cancelled() {
            send_terminal(
                &job,
                JobEvent::Cancelled {
                    reason: "queue_timeout".into(),
                    prompt_tokens: 0,
                    completion_tokens: 0,
                },
            )
            .await;
            job.metrics.record_outcome("cancelled");
            job.metrics.record_cancellation();
            continue;
        }

        let cost = job.prompt.len();
        if used + cost > max_prefill && !state.active.is_empty() {
            model.queue.push_front_waiting(job);
            break;
        }
        used = used.saturating_add(cost);

        let sequence_id = state.next_sequence_id;
        state.next_sequence_id = state.next_sequence_id.wrapping_add(1);
        let active = ActiveBatchJob {
            job: job.clone(),
            prompt_tokens: 0,
            completion_tokens: 0,
        };
        state.active.insert(sequence_id, active);
        state.decode_order.push_back(sequence_id);
        model.metrics.set_active(state.active.len() as u64);

        if job.event_tx.try_send(JobEvent::Started).is_err() {
            state.active.remove(&sequence_id);
            state.decode_order.retain(|id| *id != sequence_id);
            model.metrics.set_active(state.active.len() as u64);
            continue;
        }

        let params = GenerationParams {
            prompt: job.prompt.clone(),
            max_tokens: job.max_tokens,
            temperature: job.temperature,
            top_p: job.top_p,
            seed: job.seed,
        };
        let started = Instant::now();
        let stateful = model
            .stateful_worker
            .as_ref()
            .expect("batched scheduler requires a stateful worker");
        if stateful
            .prefill(sequence_id, sequence_id, &params)
            .await
            .is_err()
        {
            state.active.remove(&sequence_id);
            state.decode_order.retain(|id| *id != sequence_id);
            model.metrics.set_active(state.active.len() as u64);
            fail_job(&job, "worker_unavailable").await;
            continue;
        }
        let outcome = await_step(model, state, events, status_rx, shutdown_rx, sequence_id).await;
        model.metrics.observe_prefill_duration(started.elapsed());
        match outcome {
            StepOutcome::Continue => {}
            StepOutcome::Shutdown | StepOutcome::Failed => return false,
        }
    }
    true
}

async fn await_step(
    model: &ModelRuntime,
    state: &mut BatchState,
    events: &WorkerEventStream,
    status_rx: &mut watch::Receiver<WorkerStatus>,
    shutdown_rx: &mut watch::Receiver<bool>,
    command_id: u64,
) -> StepOutcome {
    let mut ticker = tokio::time::interval(Duration::from_millis(10));
    loop {
        if *shutdown_rx.borrow() {
            cancel_all_active(model, state).await;
            return StepOutcome::Shutdown;
        }
        let status = status_rx.borrow().clone();
        if status.stopped || !status.ready {
            fail_all_active(model, state, "worker_unavailable").await;
            return StepOutcome::Failed;
        }

        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else {
                    fail_all_active(model, state, "worker_unavailable").await;
                    return StepOutcome::Failed;
                };
                match event {
                    WorkerEvent::Token { sequence_id, token_id, text, event_seq, .. } => {
                        let Some(active) = state.active.get(&sequence_id) else {
                            continue;
                        };
                        let event = JobEvent::Token { token_id, text, event_seq };
                        if active.job.event_tx.try_send(event).is_err() {
                            active.job.cancel.cancel();
                        }
                    }
                    WorkerEvent::Finished { sequence_id, finish_reason, prompt_tokens, completion_tokens, .. } => {
                        let Some(active) = state.active.remove(&sequence_id) else {
                            continue;
                        };
                        state.decode_order.retain(|id| *id != sequence_id);
                        model.metrics.set_active(state.active.len() as u64);
                        model.metrics.record_outcome("finished");
                        model.metrics.record_tokens(prompt_tokens, completion_tokens);
                        model.metrics.record_prefill_tokens(prompt_tokens);
                        model.metrics.observe_request_duration(active.job.received_at.elapsed());
                        send_terminal(
                            &active.job,
                            JobEvent::Finished {
                                finish_reason,
                                prompt_tokens,
                                completion_tokens,
                            },
                        )
                        .await;
                    }
                    WorkerEvent::Cancelled { sequence_id, reason, prompt_tokens, completion_tokens, .. } => {
                        let Some(active) = state.active.remove(&sequence_id) else {
                            continue;
                        };
                        state.decode_order.retain(|id| *id != sequence_id);
                        model.metrics.set_active(state.active.len() as u64);
                        model.metrics.record_outcome("cancelled");
                        model.metrics.record_tokens(prompt_tokens, completion_tokens);
                        model.metrics.observe_request_duration(active.job.received_at.elapsed());
                        send_terminal(
                            &active.job,
                            JobEvent::Cancelled {
                                reason,
                                prompt_tokens,
                                completion_tokens,
                            },
                        )
                        .await;
                    }
                    WorkerEvent::Error { sequence_id, code, message, fatal, .. } => {
                        if sequence_id == 0 {
                            fail_all_active(model, state, &code).await;
                            return StepOutcome::Failed;
                        }
                        let Some(active) = state.active.remove(&sequence_id) else {
                            continue;
                        };
                        state.decode_order.retain(|id| *id != sequence_id);
                        model.metrics.set_active(state.active.len() as u64);
                        model.metrics.record_outcome("error");
                        model.metrics.record_error(&code);
                        model.metrics.observe_request_duration(active.job.received_at.elapsed());
                        send_terminal(
                            &active.job,
                            JobEvent::Error {
                                code,
                                message,
                                fatal,
                            },
                        )
                        .await;
                    }
                    WorkerEvent::StepDone { request_id } => {
                        if request_id == command_id {
                            return StepOutcome::Continue;
                        }
                    }
                }
            }
            _ = ticker.tick() => {
                cancel_signalled(model, state).await;
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    cancel_all_active(model, state).await;
                    return StepOutcome::Shutdown;
                }
            }
            changed = status_rx.changed() => {
                if changed.is_err() {
                    fail_all_active(model, state, "worker_unavailable").await;
                    return StepOutcome::Failed;
                }
            }
        }
    }
}

fn select_decode_ids(state: &mut BatchState, max: usize) -> Vec<u64> {
    let mut selected = Vec::with_capacity(max);
    let attempts = state.decode_order.len();
    for _ in 0..attempts {
        if selected.len() >= max {
            break;
        }
        let Some(sequence_id) = state.decode_order.pop_front() else {
            break;
        };
        if state.active.contains_key(&sequence_id) {
            selected.push(sequence_id);
        }
    }
    if selected.len() < max {
        for sequence_id in state.active.keys() {
            if selected.len() >= max {
                break;
            }
            if !selected.contains(sequence_id) {
                selected.push(*sequence_id);
            }
        }
    }
    selected
}

async fn cancel_signalled(model: &ModelRuntime, state: &mut BatchState) {
    let cancelled: Vec<u64> = state
        .active
        .iter()
        .filter(|(_, active)| active.job.cancel.is_cancelled())
        .map(|(sequence_id, _)| *sequence_id)
        .collect();
    for sequence_id in cancelled {
        cancel_active(model, state, sequence_id).await;
    }
}

async fn cancel_active(model: &ModelRuntime, state: &mut BatchState, sequence_id: u64) {
    let Some(active) = state.active.remove(&sequence_id) else {
        return;
    };
    state.decode_order.retain(|id| *id != sequence_id);
    model.metrics.set_active(state.active.len() as u64);
    if let Some(stateful) = model.stateful_worker.as_ref() {
        let _ = stateful.cancel_sequence(sequence_id).await;
    }
    model.metrics.record_outcome("cancelled");
    model.metrics.record_cancellation();
    model
        .metrics
        .observe_request_duration(active.job.received_at.elapsed());
    send_terminal(
        &active.job,
        JobEvent::Cancelled {
            reason: "cancelled".into(),
            prompt_tokens: active.prompt_tokens,
            completion_tokens: active.completion_tokens,
        },
    )
    .await;
}

async fn cancel_all_active(model: &ModelRuntime, state: &mut BatchState) {
    let sequence_ids: Vec<u64> = state.active.keys().copied().collect();
    for sequence_id in sequence_ids {
        cancel_active(model, state, sequence_id).await;
    }
    state.decode_order.clear();
    model.metrics.set_active(0);
}

async fn fail_all_active(model: &ModelRuntime, state: &mut BatchState, code: &str) {
    let active: Vec<ActiveBatchJob> = std::mem::take(&mut state.active).into_values().collect();
    state.decode_order.clear();
    model.metrics.set_active(0);
    for active in active {
        model.metrics.record_outcome("error");
        model.metrics.record_error(code);
        model
            .metrics
            .observe_request_duration(active.job.received_at.elapsed());
        fail_job(&active.job, code).await;
    }
}

async fn fail_job(job: &Job, code: &str) {
    job.metrics.record_outcome("error");
    job.metrics.record_error(code);
    send_terminal(
        job,
        JobEvent::Error {
            code: code.to_string(),
            message: "The selected model is not ready.".to_string(),
            fatal: false,
        },
    )
    .await;
}

async fn send_terminal(job: &Job, event: JobEvent) {
    let _ = tokio::time::timeout(Duration::from_millis(250), job.event_tx.send(event)).await;
}
