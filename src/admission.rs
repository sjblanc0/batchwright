//! Per-model bounded admission queue.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::{mpsc, Notify};

use crate::metrics::ModelMetrics;

#[derive(Debug, Clone, Default)]
pub struct CancelSignal {
    flag: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancelSignal {
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }

        self.notify.notified().await;
    }
}

#[derive(Debug)]
pub enum JobEvent {
    Started,
    Token {
        token_id: i32,
        text: String,
        event_seq: u32,
    },
    Finished {
        finish_reason: String,
        prompt_tokens: u32,
        completion_tokens: u32,
    },
    Cancelled {
        reason: String,
        prompt_tokens: u32,
        completion_tokens: u32,
    },
    Error {
        code: String,
        message: String,
        fatal: bool,
    },
}

#[derive(Debug)]
pub struct Job {
    pub public_id: String,
    pub received_at: Instant,
    pub enqueued_at: Instant,
    pub prompt: String,
    pub max_tokens: u32,
    pub temperature: f32,
    pub top_p: f32,
    pub seed: Option<i64>,
    pub event_tx: mpsc::Sender<JobEvent>,
    pub cancel: CancelSignal,
    pub metrics: Arc<ModelMetrics>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueFull;

pub struct AdmissionQueue {
    state: Mutex<QueueState>,
    notify: Notify,
    max_waiting: usize,
    metrics: Arc<ModelMetrics>,
}

struct QueueState {
    waiting: VecDeque<Arc<Job>>,
    active: Option<Arc<Job>>,
}

impl AdmissionQueue {
    pub fn new(max_waiting: usize, metrics: Arc<ModelMetrics>) -> Self {
        Self {
            state: Mutex::new(QueueState {
                waiting: VecDeque::new(),
                active: None,
            }),
            notify: Notify::new(),
            max_waiting,
            metrics,
        }
    }

    pub fn submit(&self, job: Arc<Job>) -> Result<(), QueueFull> {
        let mut state = self.state.lock().expect("admission queue poisoned");
        if state.waiting.len() >= self.max_waiting {
            return Err(QueueFull);
        }

        state.waiting.push_back(job);
        self.metrics.set_waiting(state.waiting.len() as u64);
        self.notify.notify_one();
        Ok(())
    }

    pub fn cancel_job(&self, job: &Arc<Job>) {
        job.cancel.cancel();

        let mut state = self.state.lock().expect("admission queue poisoned");
        if let Some(position) = state
            .waiting
            .iter()
            .position(|waiting| Arc::ptr_eq(waiting, job))
        {
            state.waiting.remove(position);
        }
        self.metrics.set_waiting(state.waiting.len() as u64);
    }

    pub async fn next_job(&self) -> Arc<Job> {
        loop {
            {
                let mut state = self.state.lock().expect("admission queue poisoned");
                if let Some(job) = state.waiting.pop_front() {
                    state.active = Some(job.clone());
                    self.metrics.set_waiting(state.waiting.len() as u64);
                    self.metrics.set_active(1);
                    return job;
                }
            }

            self.notify.notified().await;
        }
    }

    pub fn finish_job(&self, job: &Arc<Job>) {
        let mut state = self.state.lock().expect("admission queue poisoned");
        if state
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, job))
        {
            state.active = None;
            self.metrics.set_active(0);
        }

        self.metrics.set_waiting(state.waiting.len() as u64);
    }

    pub fn take_waiting(&self) -> Option<Arc<Job>> {
        let mut state = self.state.lock().expect("admission queue poisoned");
        let job = state.waiting.pop_front();
        self.metrics.set_waiting(state.waiting.len() as u64);
        job
    }

    pub fn push_front_waiting(&self, job: Arc<Job>) {
        let mut state = self.state.lock().expect("admission queue poisoned");
        state.waiting.push_front(job);
        self.metrics.set_waiting(state.waiting.len() as u64);
    }

    pub async fn notified(&self) {
        self.notify.notified().await;
    }

    pub fn drain_waiting(&self) -> Vec<Arc<Job>> {
        let mut state = self.state.lock().expect("admission queue poisoned");
        let waiting = state.waiting.drain(..).collect();

        self.metrics.set_waiting(0);
        waiting
    }

    pub fn waiting_len(&self) -> usize {
        self.state
            .lock()
            .expect("admission queue poisoned")
            .waiting
            .len()
    }

    pub fn active_is_some(&self) -> bool {
        self.state
            .lock()
            .expect("admission queue poisoned")
            .active
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn job(id: &str, metrics: Arc<ModelMetrics>) -> Arc<Job> {
        let (tx, _rx) = mpsc::channel(4);
        let now = Instant::now();
        Arc::new(Job {
            public_id: id.to_string(),
            received_at: now,
            enqueued_at: now,
            prompt: "x".into(),
            max_tokens: 1,
            temperature: 0.0,
            top_p: 1.0,
            seed: None,
            event_tx: tx,
            cancel: CancelSignal::default(),
            metrics,
        })
    }

    #[tokio::test]
    async fn waiting_and_active_capacity() {
        let metrics = Arc::new(ModelMetrics::default());
        let queue = AdmissionQueue::new(1, metrics.clone());
        let first = job("1", metrics.clone());
        let second = job("2", metrics.clone());
        let third = job("3", metrics.clone());

        queue.submit(first.clone()).unwrap();
        let active = queue.next_job().await;
        assert!(Arc::ptr_eq(&active, &first));
        assert!(queue.active_is_some());

        queue.submit(second).unwrap();

        assert_eq!(queue.submit(third), Err(QueueFull));
        queue.finish_job(&active);
        assert!(!queue.active_is_some());
    }

    #[tokio::test]
    async fn cancel_removes_waiter() {
        let metrics = Arc::new(ModelMetrics::default());
        let queue = AdmissionQueue::new(2, metrics.clone());
        let waiting = job("1", metrics);
        queue.submit(waiting.clone()).unwrap();

        queue.cancel_job(&waiting);
        assert!(waiting.cancel.is_cancelled());
        assert_eq!(queue.waiting_len(), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), queue.next_job())
                .await
                .is_err()
        );
    }
}
