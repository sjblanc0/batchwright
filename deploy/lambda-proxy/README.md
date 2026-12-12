# Lambda proxy

This is an optional edge adapter. It forwards non-streaming public completion requests to the Rust control plane and never loads PyTorch or model weights.

- Baseline is non-streaming JSON. `stream=true` returns `unsupported_capability`.
- The upstream control plane remains authoritative for model routing and admission.
- Body size, timeout, and upstream errors use stable error envelopes.
- Keep the upstream URL and token in Lambda environment or a secret manager; never log request bodies or authorization headers.
- This proxy is not a `Worker` backend and does not bypass backend capability checks.

Deploy with the provided SAM template after building and pushing the image. The function URL is IAM-authenticated.
