# Split hosted GPU profile

The control plane exposes only the Rust HTTP port. The Python worker exposes only a private worker port; configure the control-plane `native` profile with a TLS endpoint and authentication.

1. Build the Rust binary and the worker/control-plane images on a trusted builder.
2. Mount model artifacts read-only; do not bake secrets into images.
3. Put `batchwright.yaml` and `worker.yaml` next to the compose file.
4. Start with `docker compose -f deploy/hosted-gpu/compose.yaml up`.

Use a private network, TLS/mTLS, and an auth-token environment variable. The compose file is a starting point, not a public deployment recipe. This profile has not been validated on real GPU hardware in CI.
