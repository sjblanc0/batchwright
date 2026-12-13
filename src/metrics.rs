//! Small bounded metrics registry with Prometheus text rendering.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BUCKETS: [f64; 12] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
];

#[derive(Debug)]
pub struct Histogram {
    bucket_counts: [AtomicU64; BUCKETS.len()],
    count: AtomicU64,
    sum_micros: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            bucket_counts: std::array::from_fn(|_| AtomicU64::new(0)),
            count: AtomicU64::new(0),
            sum_micros: AtomicU64::new(0),
        }
    }
}

impl Histogram {
    pub fn observe(&self, duration: Duration) {
        let seconds = duration.as_secs_f64();
        let micros = duration.as_micros().min(u128::from(u64::MAX)) as u64;

        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum_micros.fetch_add(micros, Ordering::Relaxed);

        for (index, bound) in BUCKETS.iter().enumerate() {
            if seconds <= *bound {
                self.bucket_counts[index].fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn render(&self, name: &str, model: &str, output: &mut String) {
        let count = self.count.load(Ordering::Relaxed);
        let sum = self.sum_micros.load(Ordering::Relaxed) as f64 / 1_000_000.0;

        for (index, bound) in BUCKETS.iter().enumerate() {
            let value = self.bucket_counts[index].load(Ordering::Relaxed);
            let _ = writeln!(
                output,
                "{name}_bucket{{model=\"{model}\",le=\"{bound}\"}} {value}"
            );
        }

        let _ = writeln!(
            output,
            "{name}_bucket{{model=\"{model}\",le=\"+Inf\"}} {count}"
        );
        let _ = writeln!(output, "{name}_sum{{model=\"{model}\"}} {sum}");
        let _ = writeln!(output, "{name}_count{{model=\"{model}\"}} {count}");
    }
}

#[derive(Debug, Default)]
pub struct ModelMetrics {
    outcomes: Mutex<HashMap<String, u64>>,
    errors: Mutex<HashMap<String, u64>>,
    prompt_tokens: AtomicU64,
    completion_tokens: AtomicU64,
    active: AtomicU64,
    waiting: AtomicU64,
    startup_failures: AtomicU64,
    rpc_failures: AtomicU64,
    queue_wait: Histogram,
    ttft: Histogram,
    request_duration: Histogram,
    inter_token: Histogram,
    prefill_duration: Histogram,
    decode_duration: Histogram,
    prefill_tokens: AtomicU64,
    batch_size: AtomicU64,
    max_batch_size: AtomicU64,
    cancellations: AtomicU64,
}

impl ModelMetrics {
    pub fn record_outcome(&self, outcome: &str) {
        let mut outcomes = self.outcomes.lock().expect("metrics outcomes poisoned");
        *outcomes.entry(outcome.to_owned()).or_insert(0) += 1;
    }

    pub fn record_error(&self, code: &str) {
        let mut errors = self.errors.lock().expect("metrics errors poisoned");
        *errors.entry(code.to_owned()).or_insert(0) += 1;
    }

    pub fn record_tokens(&self, prompt: u32, completion: u32) {
        self.prompt_tokens
            .fetch_add(u64::from(prompt), Ordering::Relaxed);
        self.completion_tokens
            .fetch_add(u64::from(completion), Ordering::Relaxed);
    }

    pub fn observe_queue_wait(&self, duration: Duration) {
        self.queue_wait.observe(duration);
    }

    pub fn observe_ttft(&self, duration: Duration) {
        self.ttft.observe(duration);
    }

    pub fn observe_request_duration(&self, duration: Duration) {
        self.request_duration.observe(duration);
    }

    pub fn observe_inter_token(&self, duration: Duration) {
        self.inter_token.observe(duration);
    }

    pub fn observe_prefill_duration(&self, duration: Duration) {
        self.prefill_duration.observe(duration);
    }

    pub fn observe_decode_duration(&self, duration: Duration) {
        self.decode_duration.observe(duration);
    }

    pub fn record_prefill_tokens(&self, tokens: u32) {
        self.prefill_tokens
            .fetch_add(u64::from(tokens), Ordering::Relaxed);
    }

    pub fn record_batch_size(&self, size: u64) {
        self.batch_size.store(size, Ordering::Relaxed);
        self.max_batch_size.fetch_max(size, Ordering::Relaxed);
    }

    pub fn record_cancellation(&self) {
        self.cancellations.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_active(&self, active: u64) {
        self.active.store(active, Ordering::Relaxed);
    }

    pub fn set_waiting(&self, waiting: u64) {
        self.waiting.store(waiting, Ordering::Relaxed);
    }

    pub fn record_startup_failure(&self) {
        self.startup_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_rpc_failure(&self) {
        self.rpc_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub fn render(&self, model: &str, worker_ready: bool, output: &mut String) {
        let outcomes = self.outcomes.lock().expect("metrics outcomes poisoned");
        for (outcome, value) in outcomes.iter() {
            let _ = writeln!(
                output,
                "batchwright_requests_total{{model=\"{model}\",outcome=\"{outcome}\"}} {value}"
            );
        }
        drop(outcomes);

        let errors = self.errors.lock().expect("metrics errors poisoned");
        for (code, value) in errors.iter() {
            let _ = writeln!(
                output,
                "batchwright_request_errors_total{{model=\"{model}\",code=\"{code}\"}} {value}"
            );
        }
        drop(errors);

        let _ = writeln!(
            output,
            "batchwright_prompt_tokens_total{{model=\"{model}\"}} {}",
            self.prompt_tokens.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            output,
            "batchwright_completion_tokens_total{{model=\"{model}\"}} {}",
            self.completion_tokens.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            output,
            "batchwright_active_requests{{model=\"{model}\"}} {}",
            self.active.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            output,
            "batchwright_waiting_requests{{model=\"{model}\"}} {}",
            self.waiting.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            output,
            "batchwright_worker_ready{{model=\"{model}\"}} {}",
            u64::from(worker_ready)
        );
        let _ = writeln!(
            output,
            "batchwright_worker_startup_failures_total{{model=\"{model}\"}} {}",
            self.startup_failures.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            output,
            "batchwright_worker_rpc_failures_total{{model=\"{model}\"}} {}",
            self.rpc_failures.load(Ordering::Relaxed)
        );

        self.queue_wait
            .render("batchwright_queue_wait_seconds", model, output);
        self.ttft.render("batchwright_ttft_seconds", model, output);
        self.request_duration
            .render("batchwright_request_duration_seconds", model, output);
        self.inter_token
            .render("batchwright_inter_token_seconds", model, output);
        self.prefill_duration
            .render("batchwright_prefill_seconds", model, output);
        self.decode_duration
            .render("batchwright_decode_seconds", model, output);

        let _ = writeln!(
            output,
            "batchwright_prefill_tokens_total{{model=\"{model}\"}} {}",
            self.prefill_tokens.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            output,
            "batchwright_decode_batch_size{{model=\"{model}\"}} {}",
            self.batch_size.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            output,
            "batchwright_decode_batch_size_max{{model=\"{model}\"}} {}",
            self.max_batch_size.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            output,
            "batchwright_cancelled_requests_total{{model=\"{model}\"}} {}",
            self.cancellations.load(Ordering::Relaxed)
        );
    }
}

#[derive(Debug)]
pub struct Metrics {
    models: BTreeMap<String, Arc<ModelMetrics>>,
}

impl Metrics {
    pub fn new(ids: impl IntoIterator<Item = String>) -> Self {
        let models = ids
            .into_iter()
            .map(|id| (id, Arc::new(ModelMetrics::default())))
            .collect();
        Self { models }
    }

    pub fn get(&self, model: &str) -> Arc<ModelMetrics> {
        self.models
            .get(model)
            .cloned()
            .unwrap_or_else(|| Arc::new(ModelMetrics::default()))
    }

    pub fn render(&self, readiness: impl IntoIterator<Item = (String, bool)>) -> String {
        let mut output = String::new();
        let ready_map: HashMap<String, bool> = readiness.into_iter().collect();

        for (model, metrics) in &self.models {
            metrics.render(
                model,
                ready_map.get(model).copied().unwrap_or(false),
                &mut output,
            );
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_render_bounded_model_labels() {
        let metrics = Metrics::new(["alpha".to_string(), "beta".to_string()]);
        let alpha = metrics.get("alpha");
        alpha.record_outcome("finished");
        alpha.record_error("queue_full");
        alpha.record_tokens(3, 5);
        alpha.observe_ttft(Duration::from_millis(20));
        alpha.observe_prefill_duration(Duration::from_millis(2));
        alpha.observe_decode_duration(Duration::from_millis(3));
        alpha.record_prefill_tokens(7);
        alpha.record_batch_size(3);
        alpha.record_cancellation();
        alpha.set_active(1);

        let rendered = metrics.render([("alpha".to_string(), true), ("beta".to_string(), false)]);
        assert!(
            rendered.contains("batchwright_requests_total{model=\"alpha\",outcome=\"finished\"} 1")
        );
        assert!(rendered
            .contains("batchwright_request_errors_total{model=\"alpha\",code=\"queue_full\"} 1"));
        assert!(rendered.contains("batchwright_prompt_tokens_total{model=\"alpha\"} 3"));
        assert!(
            rendered.contains("batchwright_ttft_seconds_bucket{model=\"alpha\",le=\"0.025\"} 1")
        );
        assert!(rendered.contains("batchwright_worker_ready{model=\"beta\"} 0"));
        assert!(rendered.contains("batchwright_prefill_seconds_count{model=\"alpha\"} 1"));
        assert!(rendered.contains("batchwright_decode_seconds_count{model=\"alpha\"} 1"));
        assert!(rendered.contains("batchwright_prefill_tokens_total{model=\"alpha\"} 7"));
        assert!(rendered.contains("batchwright_decode_batch_size{model=\"alpha\"} 3"));
        assert!(rendered.contains("batchwright_cancelled_requests_total{model=\"alpha\"} 1"));
        assert!(!rendered.contains("prompt="));
    }
}
