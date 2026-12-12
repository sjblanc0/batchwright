# AWS Lambda backend

`type: aws-lambda` is a request-scoped `Worker` implementation. The Rust control plane invokes the function directly through the AWS SDK default credential/region chain; there is no worker daemon, sidecar, or per-token Lambda invocation.

## Capabilities

- Serial, non-streaming generation through the Rust API.
- One generation per invocation.
- Model weights may be reused in a warm execution environment.
- Request KV state is reset before the invocation returns.
- No batching, cross-request KV reuse, persistent session, or GPU claim.
- Cancellation is best effort because the control plane cannot terminate an in-flight invocation.

## Handler contract

The handler loads `BATCHWRIGHT_WORKER_CONFIG` at cold start, validates the internal request model ID, tokenizes, runs the serial generation loop, samples, detokenizes, and returns token deltas plus final usage. The control plane sends data only.

Package the worker YAML at `/var/task/worker.yaml`, mount EFS, or use a bounded cold-start fetch. Never fetch model artifacts per request.

## Deployment

Use `deploy/lambda-worker/template.yaml` with an ECR image. Configure the control-plane profile with the function ARN, region, qualifier, invocation timeout, concurrency, and payload limit. Keep credentials in IAM or the Lambda environment; never put them in YAML or images.

The optional `deploy/lambda-proxy` is an edge adapter, not a worker backend. It forwards non-streaming requests to the Rust control plane and does not load torch.
