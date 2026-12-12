# Lambda worker

One Lambda invocation runs one serial, non-streaming generation. The handler loads `worker.yaml` from `BATCHWRIGHT_WORKER_CONFIG` at cold start, reuses model weights in warm environments, and resets request KV state before returning.

## Package

The image contains the Python worker runtime, `handler.py`, `lambda_runtime.py`, and the default worker YAML. Model artifacts must be baked into the image, mounted from EFS, or copied by a separate bounded cold-start step. Do not download model artifacts per request.

## Build and deploy

```bash
docker build -f deploy/lambda-worker/Dockerfile -t batchwright-lambda-worker .
aws ecr get-login-password | docker login --username AWS --password-stdin "$ECR_REGISTRY"
docker tag batchwright-lambda-worker "$ECR_REGISTRY/batchwright-lambda-worker:latest"
docker push "$ECR_REGISTRY/batchwright-lambda-worker:latest"
sam deploy --template-file deploy/lambda-worker/template.yaml \
  --stack-name batchwright-lambda-worker \
  --parameter-overrides WorkerImageUri="$ECR_REGISTRY/batchwright-lambda-worker:latest"
```

Point a control-plane `workers` profile at the `FunctionArn` output:

```yaml
workers:
  lambda-worker:
    type: aws-lambda
    function_arn: arn:aws:lambda:us-east-1:123456789012:function:batchwright-lambda-worker
    region: us-east-1
    qualifier: live
    invocation_timeout_ms: 30000
    max_concurrency: 4
    payload_limit_bytes: 262144
```

## Limits

- No GPU, persistent process, batching, cross-request KV state, or baseline streaming.
- `stream=true` is rejected by the Rust API.
- Secrets come from IAM, environment, or a secret manager. Do not put credentials in YAML or images.
- The handler owns tokenization, sampling, detokenization, and the within-invocation KV loop. The control plane sends data, never code.
