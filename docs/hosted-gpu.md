# Hosted GPU

The native backend runs the Rust control plane and one or more Python workers. The all-in-one image is the default portfolio deployment; the split profile keeps the control plane public and worker ports private.

## Build inputs

- Build `//src:batchwright` with Bazel.
- Build the worker image from `deploy/Dockerfile.worker`.
- Build the all-in-one image from `deploy/Dockerfile.gpu` with the compiled binary.
- Mount model artifacts read-only, or bake them into an immutable image.

## Security

- Expose only the Rust HTTP port.
- Use TLS/mTLS and a bearer-token environment variable for remote worker endpoints.
- Run as non-root, use read-only model mounts, and keep credentials out of YAML and images.
- Do not expose the private worker port to the public internet.

GPU memory placement and multi-model packing remain operator concerns. CI does not prove real GPU performance.
