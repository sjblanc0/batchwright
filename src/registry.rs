//! Immutable model registry and per-model runtime state.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use tokio::sync::watch;

use crate::admission::AdmissionQueue;
use crate::config::{Config, ModelConfig, SchedulerMode, WorkerType};
use crate::lambda_invoker::AwsSdkLambdaInvoker;
use crate::metrics::{Metrics, ModelMetrics};
use crate::router::{PublicModel, RoutableModel, Router};
use crate::scheduler;
use crate::worker::{RemoteWorkerSpec, WorkerSpec, WorkerStatus};
use crate::worker_contract::{StatefulWorker, Worker};
use crate::worker_lambda::{LambdaWorker, LambdaWorkerSettings};
use crate::worker_native::BatchwrightWorker;

pub struct ModelRuntime {
    pub config: ModelConfig,
    pub worker: Arc<dyn Worker>,
    pub stateful_worker: Option<Arc<dyn StatefulWorker>>,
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
            let profile = config
                .workers
                .get(&model.worker)
                .expect("validated worker profile");

            let queue = Arc::new(AdmissionQueue::new(
                model.admission.max_waiting_requests,
                model_metrics.clone(),
            ));

            let runtime = match profile.kind {
                WorkerType::Native => {
                    let endpoint = profile.endpoint_config().map(|endpoint| RemoteWorkerSpec {
                        host: endpoint.host,
                        port: endpoint.port,
                        connect_timeout: Duration::from_millis(profile.connect_timeout_ms),
                        auth_token: profile.auth_token_from_env(),
                        tls: profile.tls.clone(),
                    });

                    let spec = WorkerSpec {
                        command: profile.command.clone(),
                        endpoint,
                        model_id: model.id.clone(),
                        max_model_len: model.max_model_len,
                        startup_timeout: Duration::from_millis(model.startup_timeout_ms),
                        shutdown_grace: Duration::from_millis(config.server.shutdown_grace_ms),
                        max_rpc_frame_bytes: profile.max_rpc_frame_bytes,
                        event_buffer_capacity: model.admission.client_buffer_capacity,
                    };

                    match model.scheduler.mode {
                        SchedulerMode::Serial => {
                            let worker = BatchwrightWorker::spawn(spec).await;
                            let capabilities = worker.capabilities();
                            capabilities
                                .validate_scheduler(model.scheduler.mode)
                                .map_err(|_| DuplicateModelError)?;

                            spawn_status_watcher(worker.clone(), model_metrics.clone());

                            let backend: Arc<dyn Worker> = worker;
                            let runtime = Arc::new(ModelRuntime {
                                config: model.clone(),
                                worker: backend,
                                stateful_worker: None,
                                queue,
                                metrics: model_metrics,
                            });

                            scheduler::spawn(runtime.clone(), shutdown_rx.clone());
                            runtime
                        }
                        SchedulerMode::Batched => {
                            let worker = BatchwrightWorker::spawn_batched(spec).await;
                            let capabilities = worker.capabilities();
                            capabilities
                                .validate_scheduler(model.scheduler.mode)
                                .map_err(|_| DuplicateModelError)?;

                            spawn_status_watcher(worker.clone(), model_metrics.clone());

                            let stateful_worker: Arc<dyn StatefulWorker> = worker.clone();
                            let backend: Arc<dyn Worker> = worker;
                            let runtime = Arc::new(ModelRuntime {
                                config: model.clone(),
                                worker: backend,
                                stateful_worker: Some(stateful_worker),
                                queue,
                                metrics: model_metrics,
                            });

                            scheduler::spawn_batched(runtime.clone(), shutdown_rx.clone());
                            runtime
                        }
                    }
                }
                WorkerType::AwsLambda => {
                    let settings = LambdaWorkerSettings {
                        model_id: model.id.clone(),
                        max_model_len: model.max_model_len,
                        function_arn: profile
                            .function_arn
                            .clone()
                            .expect("validated Lambda function ARN"),
                        qualifier: profile
                            .qualifier
                            .clone()
                            .expect("validated Lambda qualifier"),
                        invocation_timeout: Duration::from_millis(
                            profile
                                .invocation_timeout_ms
                                .expect("validated Lambda invocation timeout"),
                        ),
                        max_concurrency: profile
                            .max_concurrency
                            .expect("validated Lambda concurrency"),
                        payload_limit_bytes: profile
                            .payload_limit_bytes
                            .expect("validated Lambda payload limit")
                            as usize,
                    };

                    let invoker = Arc::new(
                        AwsSdkLambdaInvoker::new(
                            profile.region.as_deref().expect("validated Lambda region"),
                        )
                        .await,
                    );

                    let worker = LambdaWorker::new(settings, invoker);
                    let capabilities = worker.capabilities();
                    capabilities
                        .validate_scheduler(model.scheduler.mode)
                        .map_err(|_| DuplicateModelError)?;

                    spawn_status_watcher(worker.clone(), model_metrics.clone());

                    let backend: Arc<dyn Worker> = worker;
                    let runtime = Arc::new(ModelRuntime {
                        config: model.clone(),
                        worker: backend,
                        stateful_worker: None,
                        queue,
                        metrics: model_metrics,
                    });

                    scheduler::spawn(runtime.clone(), shutdown_rx.clone());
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

fn spawn_status_watcher(worker: Arc<dyn Worker>, metrics: Arc<ModelMetrics>) {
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
