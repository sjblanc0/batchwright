//! Immutable model registry and per-model runtime state.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use tokio::sync::watch;

use crate::admission::AdmissionQueue;
use crate::config::{Config, ModelConfig, SchedulerMode};
use crate::metrics::{Metrics, ModelMetrics};
use crate::router::{PublicModel, RoutableModel, Router};
use crate::scheduler;
use crate::worker::{WorkerHandle, WorkerSpec, WorkerStatus};

pub struct ModelRuntime {
    pub config: ModelConfig,
    pub worker: WorkerHandle,
    pub queue: Arc<AdmissionQueue>,
    pub metrics: Arc<ModelMetrics>,
}

impl ModelRuntime {
    pub fn is_ready(&self) -> bool {
        self.worker.status().ready
    }

    pub fn status(&self) -> WorkerStatus {
        self.worker.status()
    }
}

impl RoutableModel for ModelRuntime {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn is_ready(&self) -> bool {
        self.worker.status().ready
    }

    fn public_model(&self) -> PublicModel {
        PublicModel {
            id: self.config.id.clone(),
            ready: self.is_ready(),
            max_model_len: self.config.max_model_len,
            scheduler_mode: match self.config.scheduler.mode {
                SchedulerMode::Serial => "serial".to_string(),
                SchedulerMode::Batched => "batched".to_string(),
            },
        }
    }
}

pub struct ModelRegistry {
    router: Router<ModelRuntime>,
    metrics: Metrics,
}

impl ModelRegistry {
    pub async fn start(
        config: &Config,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<Arc<Self>, DuplicateModelError> {
        let metrics = Metrics::new(config.models.iter().map(|model| model.id.clone()));
        let mut runtimes = Vec::with_capacity(config.models.len());

        for model in &config.models {
            let model_metrics = metrics.get(&model.id);
            let spec = WorkerSpec {
                command: config.worker.command.clone(),
                model_id: model.id.clone(),
                model_path: model.path.clone(),
                device: model.device.clone(),
                dtype: model.dtype.clone(),
                max_model_len: model.max_model_len,
                startup_timeout: Duration::from_millis(model.startup_timeout_ms),
                shutdown_grace: Duration::from_millis(config.server.shutdown_grace_ms),
                max_rpc_frame_bytes: config.worker.max_rpc_frame_bytes,
                event_buffer_capacity: model.admission.client_buffer_capacity,
            };
            let queue = Arc::new(AdmissionQueue::new(
                model.admission.max_waiting_requests,
                model_metrics.clone(),
            ));
            let runtime = match model.scheduler.mode {
                SchedulerMode::Serial => {
                    let worker = WorkerHandle::spawn(spec).await;
                    spawn_status_watcher(&worker, model_metrics.clone());
                    let runtime = Arc::new(ModelRuntime {
                        config: model.clone(),
                        worker,
                        queue,
                        metrics: model_metrics,
                    });
                    scheduler::spawn(runtime.clone(), shutdown_rx.clone());
                    runtime
                }
                SchedulerMode::Batched => {
                    let (worker, batch_events) = WorkerHandle::spawn_batched(spec).await;
                    spawn_status_watcher(&worker, model_metrics.clone());
                    let runtime = Arc::new(ModelRuntime {
                        config: model.clone(),
                        worker,
                        queue,
                        metrics: model_metrics,
                    });
                    scheduler::spawn_batched(runtime.clone(), batch_events, shutdown_rx.clone());
                    runtime
                }
            };
            runtimes.push(runtime);
        }

        let router = Router::new(runtimes).map_err(|_| DuplicateModelError)?;
        Ok(Arc::new(Self { router, metrics }))
    }

    pub fn route(&self, model_id: &str) -> Result<Arc<ModelRuntime>, crate::router::RouteError> {
        self.router.route(model_id)
    }

    pub fn lookup(&self, model_id: &str) -> Option<Arc<ModelRuntime>> {
        self.router.lookup(model_id)
    }

    pub fn models(&self) -> impl Iterator<Item = &Arc<ModelRuntime>> {
        self.router.models()
    }

    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    pub fn metrics_text(&self) -> String {
        self.metrics.render(
            self.models()
                .map(|model| (model.config.id.clone(), model.is_ready())),
        )
    }

    pub async fn shutdown_workers(&self, wait: Duration) {
        let shutdowns = self.models().map(|model| model.worker.shutdown(wait));
        let _ = join_all(shutdowns).await;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DuplicateModelError;

fn spawn_status_watcher(worker: &WorkerHandle, metrics: Arc<ModelMetrics>) {
    let mut status_rx = worker.status_receiver();
    tokio::spawn(async move {
        loop {
            let status = status_rx.borrow().clone();
            if status.stopped {
                if status.error.is_some() {
                    metrics.record_startup_failure();
                }
                break;
            }
            if status_rx.changed().await.is_err() {
                break;
            }
        }
    });
}
