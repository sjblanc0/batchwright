# Worker transports

A worker profile is either `native` or `aws-lambda`. Native workers use local stdio or private TCP/TLS. AWS Lambda workers are request-scoped and do not use these transports.

## Local stdio

```yaml
workers:
  local:
    type: native
    command: ["python3", "-m", "batchwright_worker", "serve", "--config", "workers/model.yaml"]
```

The control plane launches the command directly. Frames use a 4-byte big-endian length followed by one Cap'n Proto envelope. Worker stdout is binary only; diagnostics go to stderr. The worker YAML is local to the worker host and is not read by the control plane.

## Private TCP/TLS and HTTPS

`tcp://` and `https://` endpoints both carry the framed protocol over TLS; `https://` requires TLS in configuration.

```yaml
workers:
  remote:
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
```

The remote worker is started independently with its own YAML:

```yaml
model:
  id: tiny-cpu
  path: /models/tiny-cpu
  device: cpu
  dtype: float32
  max_model_len: 1024
transport:
  kind: tcp
  listen: 0.0.0.0:7000
  tls:
    cert_path: /run/secrets/worker.pem
    key_path: /run/secrets/worker-key.pem
    client_ca_path: /run/secrets/ca.pem
  auth_token_env: BATCHWRIGHT_WORKER_TOKEN
```

The client performs the TLS handshake first, then sends `BATCHWRIGHT-AUTH <token>\n` and expects `OK\n` before framed RPC. Both sides must agree on the token. Never put the token in YAML or logs; it is read from the named environment variable. Non-loopback plaintext TCP is rejected by configuration.

## Failure and lifecycle

- One remote session corresponds to one model. There is no transparent reconnect or state migration.
- A connection loss fails that model's active requests and marks only that model unready.
- Shutdown sends the existing `shutdown` envelope, waits for the configured grace period, then closes the transport.
- Remote listeners are private by default. Do not expose them to the public internet.
- TLS test certificates are ephemeral and created only in tests.

## Lambda

The Lambda backend does not use these transports. The Rust control plane invokes the function directly; the handler loads `BATCHWRIGHT_WORKER_CONFIG` from its package or mount. See `.plans/worker-config-api.md`.
