use std::sync::Arc;
use std::time::Instant;

use batchwright::admission::{AdmissionQueue, CancelSignal, Job, QueueFull};
use batchwright::metrics::ModelMetrics;
use tokio::sync::mpsc;

fn job(id: &str, metrics: Arc<ModelMetrics>) -> Arc<Job> {
    let (event_tx, _event_rx) = mpsc::channel(8);
    let now = Instant::now();

    Arc::new(Job {
        public_id: id.to_string(),
        received_at: now,
        enqueued_at: now,
        prompt: "prompt".into(),
        max_tokens: 2,
        temperature: 0.0,
        top_p: 1.0,
        seed: None,
        event_tx,
        cancel: CancelSignal::default(),
        metrics,
    })
}

#[tokio::test]
async fn batched_queue_respects_waiting_budget_and_front_requeue() {
    let metrics = Arc::new(ModelMetrics::default());
    let queue = AdmissionQueue::new(2, metrics.clone());
    let first = job("first", metrics.clone());
    let second = job("second", metrics.clone());
    let third = job("third", metrics.clone());

    queue.submit(first.clone()).unwrap();
    queue.submit(second.clone()).unwrap();
    assert_eq!(queue.submit(third), Err(QueueFull));

    let taken = queue.take_waiting().expect("first waiter");
    assert_eq!(taken.public_id, "first");
    queue.push_front_waiting(first);
    assert_eq!(queue.waiting_len(), 2);

    queue.cancel_job(&second);
    assert!(second.cancel.is_cancelled());
    assert_eq!(queue.waiting_len(), 1);

    let remaining = queue.take_waiting().expect("remaining waiter");
    assert_eq!(remaining.public_id, "first");
    assert!(queue.take_waiting().is_none());
}
