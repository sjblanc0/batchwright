# Phase 5: Multi-Model Static Demo and Safe Deployment Example

## Objective

Create a small portfolio client that lists configured models, switches models per request, streams real responses, and runs bounded browser load tests. Document a safe single-host multi-model deployment behind a reverse proxy. Do not deploy it or invent demo results.

## Read first

- `docs/design.md`, sections 2–4, 6, and 8–11
- `.plans/project-overview.md`, Principal risks and Definition of success
- Phase 4 handoff in `.plans/STATUS.md`

Phase 4 must be complete. Run all phase commands inside `.devcontainer/docker.sh run`; CI runs them through `.devcontainer/docker.sh test`.

## Files to create or change

```text
.github/workflows/ci.yml
Makefile                               # demo-check
batchwright.example.yaml
src/config.rs                         # exact CORS origin allowlist
src/api.rs                            # CORS/preflight behavior
tests/cors.rs
demo/index.html
demo/app.js
demo/lib.js                           # DOM-independent SSE/model/load logic
demo/style.css
demo/config.example.js
demo/tests/sse.test.mjs
demo/tests/model-selection.test.mjs
demo/tests/load-test.test.mjs
demo/README.md
deploy/batchwright.example.yaml
deploy/nginx.conf
deploy/batchwright.service
docs/deployment.md
scripts/demo_check.py
README.md
```

## Implementation order

### 1. YAML examples and exact CORS configuration

- Provide valid single-model and two-model YAML examples with explicit devices and bounded per-model limits.
- Add an optional list of exact allowed origins; default to no cross-origin browser access.
- Support required preflight headers/methods without reflecting arbitrary origins.
- Reject wildcard configuration in the public deployment example.
- Test allowed origin, denied origin, preflight, and same-origin/non-browser requests.
- CORS is not authentication; deployment documentation must say so.

### 2. Static multi-model demo

Use plain HTML/CSS/JavaScript with no CDN, framework, analytics, or external font dependency.

`demo/config.example.js` defines only browser-side endpoint configuration:

```js
window.BATCHWRIGHT_CONFIG = {
  endpoint: "http://127.0.0.1:8080"
};
```

The UI provides:

- Model dropdown populated from `GET /v1/models`
- Per-model readiness, context limit, and scheduler mode
- Prompt and bounded max-token input
- Streaming completion with cancel button
- The selected model ID on every completion request
- TTFT, elapsed time, output tokens, and tokens/second for the current response
- A fixed synthetic load-test workload with configurable but capped concurrency and an explicit model selection
- Live active requests, completed requests, errors, and latency summary
- A small SVG/canvas visualization based only on measured browser observations
- Clear fixture/demo/real-model labeling

Requirements:

- Switching the dropdown changes only subsequent requests; it does not call a server-side “switch model” endpoint.
- An in-flight stream remains associated with the model selected when it started.
- Parse fragmented SSE correctly.
- Abort the fetch on cancel/navigation and stop updating the UI.
- Never persist prompts or completions in localStorage.
- Never send data anywhere except the configured Batchwright endpoint.
- Handle `404`, `429`, `503`, malformed events, and disconnects visibly.
- Keep controls keyboard accessible and readable on a narrow screen.
- Do not show a speedup unless two real reports for the same model were loaded and their comparability was validated.

### 3. Reverse-proxy and service examples

`deploy/nginx.conf`:

- Terminates TLS at the reverse proxy or clearly marks where the operator's existing TLS config belongs.
- Uses `limit_req` and `limit_conn` per client IP.
- Disables response buffering for SSE.
- Sets bounded request-body and timeout values.
- Exposes only the intended API routes.
- Does not expose worker stdio, Cap'n Proto endpoints, profiling, or administrative endpoints.

`deploy/batchwright.service`:

- Runs as an unprivileged dedicated user.
- Uses an explicit working directory and YAML config path.
- Makes model directories read-only and only required state directories writable.
- Uses practical systemd hardening options without breaking GPU access.
- Leaves restart policy explicit; Batchwright itself does not replay active generations.

`docs/deployment.md` must include:

1. Local two-model fixture smoke setup.
2. Real multi-model YAML configuration with local model paths and explicit devices.
3. Memory warning for colocating models on one GPU; no automatic placement guarantee.
4. Reverse-proxy and CORS setup for the personal site's exact origin.
5. Per-model prompt, output, queue, active-sequence, and connection limits.
6. Firewall guidance: only the proxy is public.
7. Log inspection and prompt-privacy guidance.
8. Per-model worker failure and whole-server shutdown behavior.
9. A statement that the example is a portfolio deployment, not a hardened multi-tenant service.

### 4. Demo validation

`scripts/demo_check.py` verifies:

- Required assets and example config exist.
- No external script, stylesheet, font, image, or analytics URL is referenced.
- The configured demo concurrency/output caps match documented constants.
- Both YAML examples parse and contain unique model IDs.
- Deployment examples contain no real hostname, credential, token, or personal path.
- Fixture benchmark artifacts are not referenced as measured demo results.

Keep behavioral API/CORS/routing tests in Rust; do not turn `demo-check` into a source-text test suite.

Put DOM-independent demo behavior in `demo/lib.js`:

- Incremental SSE parsing across arbitrary chunk boundaries
- Binding an in-flight request to the model selected when it started
- Cancel/abort state transitions
- Bounded concurrency/output-cap calculations for the demo load test
- Error-code presentation mapping

Test those functions with Node's built-in `node:test` and `node:assert` under `demo/tests/`. No npm dependencies or external test framework. `app.js` should contain only DOM wiring and fetch calls.

### 5. README

Update README with:

- A concise multi-model project description and architecture diagram
- YAML configuration example with two models
- Actual setup/test/smoke commands
- Fixture quickstart
- Real-model quickstart pointing to deployment docs
- Demo screenshot/GIF only if a real one exists; otherwise omit it
- Measured benchmark links only if real reports exist; otherwise say “not yet measured”
- Explicit compatibility limitations and non-goals

## Test deliverables

- `tests/cors.rs` using Rust libtest: allowed and denied origins, preflight behavior, missing origin, exact allowlist matching, and no wildcard reflection.
- `demo/tests/sse.test.mjs` using `node:test`: fragmented events, multiple events per chunk, comments, malformed data, terminal event handling, and UTF-8 decoding.
- `demo/tests/model-selection.test.mjs`: model binding per request, in-flight stream remains on its original model, and later requests use the newly selected model.
- `demo/tests/load-test.test.mjs`: bounded concurrency/output caps, cancellation accounting, and no unbounded request generation.
- `scripts/demo_check.py`: required assets, no external URLs, YAML example consistency, no deployment secrets/personal paths, and no fixture report presented as measured performance.
- `make demo-check` runs the Rust CORS tests, Python asset/config checks, and Node built-in tests. The manual browser check remains a separate documented smoke.

## CI deliverables

- Extend `make ci` with `demo-check`.
- Node is already installed in the dev-container image. Update `.devcontainer/Dockerfile` if the pinned Node version changes. Do not add `actions/setup-node` or install Node on the host.
- Do not run `npm install`; demo tests use Node built-ins only.
- Run the required `ci` check through `.devcontainer/docker.sh test` and upload demo-check logs on failure.
- The phase is incomplete until the required `ci` check passes, or the check is recorded as pending with a reason.

## Acceptance

```bash
make lint
make test
make serve-smoke
make batch-smoke
make bench-smoke
make demo-check
make ci
```

Also manually serve `demo/` as static files against the two-model fixture server and verify model listing, per-request switching, streaming, cancellation, overload display, and a capped browser load test. Record the browser and OS used; do not claim cross-browser coverage from one manual check.

## Handoff

Record exact automated results, `make ci` result, GitHub Actions status, and the manual browser check in `.plans/STATUS.md`. No public URL is required.

## Done when

A visitor can open the static demo, select any ready configured model, stream a response, switch models on the next request, and run a bounded load test; the repository contains a safe single-host multi-model deployment example. Demo logic and CORS tests are part of the required CI check.