# Batchwright: Design Overview

**Status:** design only. No implementation, benchmark, or model-quality result exists yet.

## 1. Summary

Batchwright is a single-node, multi-model inference server for decoder-only language models. It owns the serving path: YAML configuration, model routing, admission control, scheduling, request lifecycle, streaming, cancellation, metrics, and benchmarks. Tensor operations remain delegated to PyTorch and each model's existing kernels.

Multiple models can be loaded concurrently. Every completion request names its model, and the server routes it to that model's isolated worker and scheduler. There is no mutable global “current model.”

The project is intentionally narrow. Its purpose is to demonstrate and measure the systems work between clients and models, not to replace PyTorch, vLLM, or an inference kernel library.

```text
                         ┌─ model A queue/scheduler ─ worker A ─ weights A
client ─ model router ───┤
                         └─ model B queue/scheduler ─ worker B ─ weights B
```

## 2. Goals and non-goals

### Goals

- Serve multiple locally configured causal language models concurrently on one host.
- Use YAML for server, worker, admission, scheduler, and model-serving definitions.
- Isolate each model in its own Python worker process with independent readiness and failure state.
- Select a model per request through the public `model` field and the internal RPC `model_id` field.
- Use Cap'n Proto schemas and wire encoding for the internal RPC contract.
- Keep the network-facing server, routing, admission, and scheduling in Rust.
- Provide serial and iteration-level batched scheduling independently for each model.
- Bound per-model queueing and active work; reject overload instead of accumulating unbounded latency.
- Stream tokens, propagate cancellation, and release per-request state.
- Make correctness testable without model downloads or a GPU.
- Measure per-model and multi-model serving behavior without fabricating results.

### Non-goals for V0

- Training, fine-tuning, or elastic training
- Distributed or multi-host inference
- Dynamic model load/unload through the public API
- Automatic GPU placement or automatic memory partitioning
- Cross-model batching or shared KV state
- A global/session-level model switch
- Model upload or arbitrary model paths supplied by clients
- Chat templates, multimodal input, tool calling, or embeddings
- Custom tensor, CUDA, attention, or quantization kernels
- PagedAttention, speculative decoding, prefix caching, or LoRA serving
- TLS, authentication, billing, or multi-tenant isolation in the application itself
- Claims of production readiness or superiority to existing inference servers

A reverse proxy may provide TLS and public-demo rate limiting. Those concerns are not hidden inside the server.

## 3. Architecture

![Batchwright multi-model system overview](images/system-overview.svg)

### 3.1 Rust server: `batchwright`

Owns:

- YAML parsing, validation, and the immutable model registry
- HTTP/SSE API and per-request model routing
- One bounded admission queue and scheduler per configured model
- One worker supervisor per model
- Cap'n Proto RPC framing, correlation, and schema validation
- Public request IDs and worker-local sequence IDs
- Streaming fan-in from workers to client connections
- Per-model readiness and metrics

The server never imports PyTorch, reads model weights, or manipulates tensors.

### 3.2 Python model worker: `batchwright-worker`

There is exactly one worker process per loaded model. A worker owns:

- One local tokenizer and model
- Tokenization and incremental UTF-8 detokenization
- Sampling and seeded per-request random generators
- Reference full-recompute generation for correctness tests
- Cached serial generation
- Batched prefill/decode and per-sequence KV-cache lifecycle
- Model execution through PyTorch/Transformers and their existing kernels

Workers have no public network listener by default. A native worker communicates over stdio or a private TCP/TLS endpoint. A Lambda worker is invoked by the control plane and runs inside AWS's execution environment. Diagnostics go to stderr or the worker log.

### 3.3 Why one worker per model

- A model crash or CUDA OOM does not directly corrupt another model's worker.
- Readiness, startup timeout, queueing, scheduling, and failure are independent.
- Model-specific dtype/device/cache behavior stays isolated.
- The router and scheduler remain testable with fake workers.
- No Python global model state or cross-model cache locking is needed.

The costs are one Python/PyTorch process per model and duplicated runtime memory. Multiple models on one GPU can still contend for memory and compute; V0 does not pretend to solve placement or isolation.

## 4. YAML configuration

The server uses one human-authored `batchwright.yaml`. YAML defines **serving configuration**, not the model's neural architecture. Hugging Face `config.json`, tokenizer files, and weights remain in each local model directory.

```yaml
server:
  listen: 127.0.0.1:8080
  shutdown_grace_ms: 10000

workers:
  local-worker:
    type: native
    command:
      - .venv/bin/python
      - -m
      - batchwright_worker
      - serve
      - --config
      - workers/llama-local.yaml
    max_rpc_frame_bytes: 1048576

  remote-worker:
    type: native
    endpoint: tcp://worker.internal:7000
    connect_timeout_ms: 5000
    request_timeout_ms: 30000
    auth_token_env: BATCHWRIGHT_WORKER_TOKEN
    tls:
      ca_path: /run/secrets/batchwright-ca.pem
      cert_path: /run/secrets/batchwright-client.pem
      key_path: /run/secrets/batchwright-client-key.pem
      server_name: worker.internal

  lambda-worker:
    type: aws-lambda
    function_arn: arn:aws:lambda:us-east-1:123456789012:function:batchwright-tiny-lambda
    region: us-east-1
    qualifier: live
    invocation_timeout_ms: 30000
    max_concurrency: 4
    payload_limit_bytes: 262144

models:
  - id: llama-local
    worker: local-worker
    max_model_len: 4096
    startup_timeout_ms: 120000
    admission:
      max_waiting_requests: 64
      queue_timeout_ms: 30000
      client_buffer_capacity: 64
    scheduler:
      mode: batched
      max_active_sequences: 8
      max_prefill_tokens_per_iteration: 2048
      max_decode_tokens_per_iteration: 8
      max_request_output_tokens: 256

  - id: tiny-cpu
    worker: remote-worker
    max_model_len: 1024
    startup_timeout_ms: 30000
    admission:
      max_waiting_requests: 16
      queue_timeout_ms: 10000
      client_buffer_capacity: 32
    scheduler:
      mode: serial
      max_active_sequences: 1
      max_prefill_tokens_per_iteration: 1024
      max_decode_tokens_per_iteration: 1
      max_request_output_tokens: 128
```

Validation rules:

- The file must be valid YAML with a bounded input size. Reject duplicate mapping keys, unknown fields, and invalid types.
- `workers` is a non-empty map. `type` is `native` or `aws-lambda`.
- A native profile has exactly one of `command` for local stdio or `endpoint` for a private remote worker. The command is executed directly, never through a shell. `https://` endpoints require TLS.
- A Lambda profile requires `function_arn`, `region`, `qualifier`, `invocation_timeout_ms`, `max_concurrency`, and `payload_limit_bytes`, and forbids native connection fields.
- Non-loopback endpoints require TLS and an authentication-token environment variable. Plaintext TCP is limited to loopback tests.
- `models` is non-empty and every ID is unique. Every model references one worker profile, and every profile is referenced exactly once.
- IDs match `[a-z0-9][a-z0-9._-]{0,63}` so they are safe for logs and bounded metric labels.
- Paths, devices, dtypes, cache limits, and listener settings are in the worker-local YAML, not this file. The control plane never reads that file.
- `serial` requires `max_active_sequences = 1`; `batched` requires a value greater than one.
- Native models require both prefill and decode token budgets. Lambda models use serial scheduling and omit those native-only budgets.
- All limits are positive and internally consistent. Native ready metadata must match the configured model ID and context limit.
- A request's prompt plus requested output must fit the selected model's `max_model_len`.
- Configuration failure prevents startup; there is no partially loaded registry.

The model artifact itself still needs a supported Hugging Face-compatible architecture, configuration, tokenizer, and weights. YAML does not make arbitrary weight formats compatible.

## 5. Internal RPC: Cap'n Proto

### 5.1 Contract and transport

Batchwright uses **Cap'n Proto for the schema and wire encoding**, carried as explicitly framed messages over stdio or a private TCP/TLS stream.

- Schema: `schema/batchwright.capnp`
- Frame: 4-byte big-endian unsigned payload length, followed by one Cap'n Proto message
- Maximum frame size: `workers.<name>.max_rpc_frame_bytes`
- Stdio stdout is binary RPC only; stderr is diagnostics
- Remote connections use TLS and an optional bearer-token prelude before framed messages
- Rust uses the `capnp` crate and build-time schema generation
- Python uses `pycapnp` and loads the shared schema at runtime
- No generated Python binding source is committed

This is a small explicit RPC protocol, not a generic capability/RPC runtime. Batchwright needs request correlation, streaming events, cancellation, and bounded backpressure; explicit framing keeps those semantics visible and testable.

Cap'n Proto avoids a separate text parse and supports efficient reads, but this is **not end-to-end zero-copy**: Python materializes request data, and text/token payloads still cross process boundaries. Serialization is not expected to make model inference faster.

### 5.2 Envelope

Every message has:

- Protocol version
- Worker-local numeric request ID
- Sequence ID where applicable
- Model ID where applicable
- A union containing exactly one payload

Message families:

| Direction | Messages |
|---|---|
| Server → worker | `hello`, `generate`, `prefill`, `decode`, `cancel`, `shutdown` |
| Worker → server | `ready`, `token`, `finished`, `cancelled`, `error`, `bye` |

`hello` carries the public model ID. The worker loads that one model from its own YAML and replies `ready` only after its self-check passes. The legacy path/device/dtype/context fields remain in the schema for compatibility but are not used by a configured worker. Every subsequent request repeats the model ID; the worker rejects a mismatch.

`generate` supports the serial baseline. `prefill` and `decode` support iteration-level batching. A decode command names the complete set of sequences participating in that iteration; the worker must not implicitly include stale sequences.

### 5.3 RPC invariants

1. The version must match; unsupported versions are fatal to that worker.
2. Frame length is checked before allocation and cannot exceed the configured maximum.
3. Cap'n Proto nesting/traversal limits are set explicitly.
4. A request has exactly one terminal event: `finished`, `cancelled`, or `error`.
5. Stream event sequence numbers increase by one per request.
6. Cancellation is idempotent. Unknown or already-finished IDs are acknowledged without side effects.
7. A sequence ID cannot be reused until the worker acknowledges its removal.
8. Malformed messages, impossible transitions, and unknown IDs are protocol errors.
9. Worker death fails that model's active requests and marks that model unready. Other models continue.
10. Socket/pipe writes are bounded. A slow consumer cannot cause an unbounded token-event buffer.
11. Prompt and completion content are never logged by default.

The worker owns incremental detokenization. It emits a text delta only when valid UTF-8 is available and flushes remaining text at termination. Token IDs and counts may accompany events for accounting, but text is the public output contract.

## 6. Routing and request lifecycle

![Batchwright routed request lifecycle](images/request-lifecycle.svg)

### 6.1 Per-request model selection

`model` is required on every completion request. The router performs an immutable registry lookup:

1. Unknown ID → `404 model_not_found`.
2. Known but not ready → `503 model_not_ready`.
3. Ready → enter that model's admission queue.

A streaming request remains bound to the selected worker for its lifetime. Clients switch models by changing the field on the next request; no server-side session state changes.

### 6.2 States

```text
received → routed → queued → prefilling → decoding → finished
              │        │          │           │
              │        │          │           ├─→ cancelled
              │        │          │           └─→ failed
              │        │          └─→ cancelled / failed
              │        └─→ rejected / timed_out / cancelled
              └─→ unknown model / model not ready
```

- `routed`: the immutable model registry entry has been selected.
- `queued`: admitted to that model's queue but not yet given model state.
- `prefilling`: prompt is being processed and the first token is pending.
- `decoding`: KV state exists and the sequence participates in decode iterations.
- Terminal states release queue slots, sequence IDs, stream buffers, and KV state.

## 7. Scheduling

![Batchwright per-model scheduler iterations](images/scheduler-iterations.svg)

Each model has an independent scheduler and worker. **There is no cross-model batching.** A batch contains sequences for exactly one model.

### 7.1 Serial mode

- At most one active generation for that model.
- FIFO admission with a bounded waiter count.
- Uses the cached serial runtime when available; full recompute remains a test oracle.
- Other models may still execute concurrently in their own workers.

### 7.2 Batched mode

At each per-model iteration the scheduler:

1. Observes disconnects, deadlines, and cancellation requests.
2. Retires sequences whose terminal events were received.
3. Admits waiting work while that model's sequence and token budgets permit.
4. Runs prefill for newly admitted work, subject to the prefill-token budget.
5. Runs one decode step for the explicitly selected active sequences.
6. Publishes returned token events before starting the next iteration.

New work joins only at iteration boundaries. A slow client must not block scheduling: each client has a bounded outbound buffer. If that buffer remains full past its deadline, the request is cancelled and its model state released.

V0 uses simple contiguous per-sequence KV allocations owned by each worker. It does not claim PagedAttention or fragmentation-free allocation.

### 7.3 Budgets

Budgets are per model:

- `max_waiting_requests`
- `max_active_sequences`
- `max_model_len`
- `max_prefill_tokens_per_iteration`
- `max_decode_tokens_per_iteration`
- `max_request_output_tokens`
- `queue_timeout`
- `client_buffer_capacity`

Budget checks use conservative configured limits, not observed free memory. Multiple models on one device require operator-chosen limits; Batchwright does not infer safe aggregate GPU memory usage.

## 8. HTTP API

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/healthz` | Rust process liveness; does not wait on model execution |
| `GET` | `/readyz` | Aggregate readiness plus per-model status; optional `?model=` for one model |
| `GET` | `/v1/models` | List configured models and their readiness/limits |
| `POST` | `/v1/completions` | Text completion, regular or SSE streaming |
| `GET` | `/metrics` | Prometheus text exposition |

`/readyz` returns success when at least one model is ready and includes every model's state. `?model=<id>` returns readiness for that model and `404` for an unknown ID. A single failed worker does not make healthy models unavailable.

### Completion request

```json
{
  "model": "llama-local",
  "prompt": "Once upon a time",
  "max_tokens": 64,
  "temperature": 0,
  "top_p": 1,
  "seed": 42,
  "stream": true
}
```

Validation:

- `model` is required and must exactly match a configured ID.
- `prompt` must be a string and is UTF-8 encoded exactly once.
- `max_tokens` is positive and bounded by the selected model's configuration.
- `temperature` is finite and non-negative; zero means greedy decoding.
- `top_p` is in `(0, 1]`.
- `seed` is optional. Seeded requests use a worker-side generator local to that request.
- `stream=true` is accepted only when the selected worker advertises streaming. Lambda-backed models return `unsupported_capability`.
- Unknown fields are rejected rather than silently ignored.
- Prompt and output limits are explicit; no silent truncation.

### Model list

`GET /v1/models` returns only configured public metadata:

```json
{
  "models": [
    {
      "id": "llama-local",
      "ready": true,
      "max_model_len": 4096,
      "scheduler_mode": "batched"
    },
    {
      "id": "tiny-cpu",
      "ready": false,
      "max_model_len": 1024,
      "scheduler_mode": "serial"
    }
  ]
}
```

It never exposes filesystem paths, worker command lines, or environment variables.

### Responses

Non-streaming responses include an ID, selected model ID, creation time, one choice, finish reason, and prompt/completion token counts.

Streaming uses SSE. Each data item contains a monotonically numbered delta with text and optional token metadata. The final item contains the finish reason and usage; `[DONE]` terminates the stream. A client disconnect ends the HTTP response but triggers worker cancellation.

Errors use one envelope:

```json
{
  "error": {
    "code": "model_not_ready",
    "message": "The selected model is not ready.",
    "request_id": "req_..."
  }
}
```

Stable status mapping:

| Status | Meaning |
|---:|---|
| `400` | Malformed JSON or invalid field combination |
| `404` | Unknown model |
| `413` | Prompt or requested output exceeds the selected model's limits |
| `422` | Semantically invalid sampling/request parameters |
| `429` | Selected model's admission queue is full |
| `422` | Unsupported request mode, such as streaming on a Lambda-backed model |
| `503` | Selected model's worker is not ready |
| `504` | Selected model's queue deadline expired |
| `500` | Internal error without traceback or prompt content |

## 9. Metrics and timing

Required metrics:

- Requests by model and terminal outcome/stable error code
- Prompt and generated token counters by model
- Queue wait time by model
- Time to first token (TTFT)
- Inter-token latency
- End-to-end request latency
- Prefill and decode iteration duration by model
- Scheduler batch size and prefill-token histograms by model
- Waiting requests and active sequences by model
- Worker readiness, startup failures, and RPC failures by model

`model` is an allowed metric label because it comes from the bounded configured registry. Request ID, prompt, completion, model path, worker command, and arbitrary exception text remain forbidden labels.

Timing definitions:

- **Queue wait:** admission timestamp to first prefill start.
- **TTFT:** request receipt at the server to first text delta sent to the client.
- **Inter-token latency:** time between successive text deltas for one request.
- **Throughput:** completed output tokens divided by measured wall time, with incomplete/cancelled requests reported separately.
- **Offered load:** requested arrival rate, not merely the rate the server managed to admit.

Reports include model ID, hardware, model identifier/revision, dtype, device, effective per-model configuration, Batchwright version, warmup, prompt/output distributions, and raw per-request results. Multi-model reports separate per-model results from aggregate host results. Fixture runs are marked `fixture: true` and cannot populate portfolio performance claims.

## 10. Failure semantics

| Event | Required behavior |
|---|---|
| Invalid YAML or duplicate model ID | Refuse startup; no listener and no workers |
| Invalid request | Reject before queue admission; no worker command |
| Unknown model | Return `404`; no queue admission |
| Model not ready | Return `503`; other models remain available |
| Selected model's queue full | Return `429`; do not allocate a sequence |
| Queue deadline | Return `504`; remove waiter |
| Client disconnect | Cancel request on its bound worker and release buffers/KV state |
| Worker request error | Fail only that request if the worker proves its state remains consistent |
| Worker protocol violation or death | Fail that model's active requests, mark it unready, leave other models running |
| All workers unavailable | `/readyz` fails; `/healthz` may remain live for diagnostics |
| Model load failure | That model never becomes ready; other configured models may continue |
| Output/context limit | Finish with an explicit length/limit reason; never wrap or truncate silently |
| Shutdown signal | Stop admission, cancel all models' active work, allow a bounded grace period, then terminate workers |

V0 does not automatically restart a failed worker or replay its active requests. An external service manager may restart the whole server.

## 11. Testing strategy

### Fast, offline tests

- YAML parsing, duplicate-key/unknown-field rejection, duplicate model IDs, and per-model limit validation.
- Cap'n Proto round trips, frame limits, version mismatch, malformed payloads, and traversal/nesting limits.
- Rust routing/admission/state-transition tests with at least two fake workers.
- Python sampling, detokenization, reference generation, and cache tests.
- A tiny randomly initialized model and byte-level tokenizer generated locally. Fixtures test control flow only.
- Cached-versus-reference and serial-versus-batched greedy parity.
- Cross-request and cross-model isolation.

### Multi-model integration tests

- Start two fake workers with different model IDs and independent readiness.
- Route concurrent requests by the public `model` field.
- Verify each request reaches only its selected worker.
- Verify a streaming request remains bound to one model.
- Fill one model's queue and confirm the other still accepts work.
- Kill one worker and confirm only that model becomes unready/fails.
- Verify `/v1/models` and `/readyz` report per-model state accurately.
- Verify metrics use configured model IDs and no forbidden labels.

### Real-model validation

Explicit user action, not a CI requirement:

- Load at least one pinned local model per supported model family.
- Compare greedy output against direct Transformers generation.
- Run serial/batched parity.
- If multiple real models are configured, run a contention test and report per-model and aggregate results separately.



## 12. Deployment

See [deployment.md](deployment.md), [hosted-gpu.md](hosted-gpu.md), and [lambda.md](lambda.md) for provider profiles and limits.
