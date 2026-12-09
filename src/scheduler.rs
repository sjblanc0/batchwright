//! Per-model serial admission scheduling.

use std::sync::Arc;
use tokio::sync::watch;

use crate::admission::{Job, JobEvent};
use crate::registry::ModelRuntime;
use crate::worker::{GenerationParams, WorkerEvent};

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
    let mut session = match model.worker.start_generation(params).await {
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
                    Some(WorkerEvent::Token { token_id, text, event_seq }) => {
                        if job.event_tx.send(JobEvent::Token { token_id, text, event_seq }).await.is_err()
                            && !cancel_sent
                        {
                            session.cancel().await;
                            cancel_sent = true;
                        }
                    }
                    Some(WorkerEvent::Finished { finish_reason, prompt_tokens, completion_tokens }) => {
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
                    Some(WorkerEvent::Cancelled { reason, prompt_tokens, completion_tokens }) => {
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
                    Some(WorkerEvent::Error { code, message, fatal }) => {
                        job.metrics.record_outcome("error");
                        job.metrics.record_error(&code);
                        job.metrics.observe_request_duration(job.received_at.elapsed());
                        let _ = job.event_tx.send(JobEvent::Error { code, message, fatal }).await;
                        model.queue.finish_job(&job);
                        return !shutdown_requested;
                    }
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
                session.cancel().await;
                cancel_sent = true;
            }
            changed = shutdown_rx.changed(), if !shutdown_requested => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    shutdown_requested = true;
                    if !cancel_sent {
                        session.cancel().await;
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
