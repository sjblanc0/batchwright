<p align="center">
  <img src="docs/images/banner.png" alt="Batchwright: a hammer striking an anvil" width="100%">
</p>

# Batchwright

Batchwright serves several language models from one small Rust server. Each request names a model, and the server sends it to that model's own worker.

I built this to learn the serving side of LLM inference by writing it myself. PyTorch still does the model math. The stuff around the models, like config, routing, queues, scheduling, and streaming, is the point of the project.

## How it works

The Rust server is the only public piece. It reads a YAML config, serves an HTTP/SSE API, and keeps a separate bounded queue for each model, so one busy model does not stall the others.

Each model runs in its own Python worker process. Tokenization, sampling, and the KV cache live there. The Rust side and the workers talk Cap'n Proto, locally over stdio and across machines over TCP with TLS.

Models can also run as AWS Lambda functions. Lambda is limited (one serial request at a time, no batching, no streaming, no GPU), so those workers stay on the serial path and the config says that out loud instead of pretending otherwise.

If a worker crashes, only its model goes offline. The rest keep running.

Right now phases 0 through 5 are done: serial serving, the batched runtime, native and Lambda worker backends, and deployment adapters. Benchmarks, a hosted demo, and full end-to-end tests are still ahead.

## Running it

Docker is all you need on your machine. Rust, Python, Bazel, and Cap'n Proto all run inside the dev container, and CI builds that same container.

```bash
.devcontainer/docker.sh build   # build the container
.devcontainer/docker.sh run     # shell inside the container
.devcontainer/docker.sh test    # bazel test //...
```

Once you're in the container:

```bash
bazel build //...
bazel run //src:batchwright -- serve --config examples/fixture.yaml
```

## Tests

CI runs nine checks on every pull request: a full build, formatting, lint, unit tests, and smoke tests for the worker, the server, the batch runtime, the transports, and the hosted adapters. They run offline against tiny generated models, so nothing pulls model weights from the internet.

The ones you will probably run most:

```bash
bazel test //checks:unit-tests
bazel test //tests/worker:smoke
bazel test //tests/server:smoke
bazel test //tests/batch:smoke
bazel test //tests:transport-smoke
bazel test //deploy:smoke
bazel test //...                # everything
```

Benchmarks, the demo check, and the end-to-end targets do not exist yet. They're reserved for later phases, so ignore them for now. Real models will need local weights and, for GPU stuff, actual GPU hardware. CI has neither on purpose.

## Reading more

- [Design overview](docs/design.md): the long version of how this fits together.
- [Deployment profiles](docs/deployment.md): which worker backends exist and what each one supports.
- [Worker transports](docs/transports.md): stdio, TCP/TLS, and HTTPS between the server and native workers.
- [AWS Lambda](docs/lambda.md): how the Lambda backend works and where its limits are.
- [Hosted GPU](docs/hosted-gpu.md): running it on a GPU box, all in one container or split apart.
