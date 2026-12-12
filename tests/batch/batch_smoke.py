"""End-to-end cached and batched server smoke test with real Python workers."""

from __future__ import annotations

import http.client
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from fixtures import build_fixture_model


def runfile(path: str) -> Path:
    srcdir = Path(os.environ["TEST_SRCDIR"])
    workspace = os.environ["TEST_WORKSPACE"]
    return srcdir / workspace / path


def free_port() -> int:
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = int(sock.getsockname()[1])
    sock.close()

    return port


def model_config(
    model_id: str,
    worker: str,
    *,
    mode: str,
    max_active: int,
    max_waiting: int,
    max_prefill: int,
    max_decode: int,
) -> dict:
    return {
        "id": model_id,
        "worker": worker,
        "max_model_len": 64,
        "startup_timeout_ms": 30000,
        "admission": {
            "max_waiting_requests": max_waiting,
            "queue_timeout_ms": 5000,
            "client_buffer_capacity": 32,
        },
        "scheduler": {
            "mode": mode,
            "max_active_sequences": max_active,
            "max_prefill_tokens_per_iteration": max_prefill,
            "max_decode_tokens_per_iteration": max_decode,
            "max_request_output_tokens": 32,
        },
    }


def wait_http(port: int, path: str, timeout: float = 60.0) -> tuple[int, dict]:
    deadline = time.monotonic() + timeout
    last: Exception | None = None
    while time.monotonic() < deadline:
        try:
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
            connection.request("GET", path)
            response = connection.getresponse()
            body = response.read()
            connection.close()
            return response.status, json.loads(body or b"{}")
        except Exception as error:  # noqa: BLE001 - retry startup
            last = error
            time.sleep(0.1)

    raise RuntimeError(f"HTTP endpoint {path} did not become available: {last}")


def wait_health(port: int, timeout: float = 30.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
            connection.request("GET", "/healthz")
            response = connection.getresponse()
            response.read()
            connection.close()
            if response.status == 200:
                return
        except OSError:
            pass
        time.sleep(0.1)

    raise RuntimeError("health endpoint did not become available")


def wait_ready(port: int, model: str, timeout: float = 60.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        status, _ = wait_http(port, f"/readyz?model={model}", timeout=2)
        if status == 200:
            return
        time.sleep(0.1)

    raise RuntimeError(f"model {model} did not become ready")


def sse_tokens(port: int, model: str, prompt: str, max_tokens: int) -> tuple[list[int], str | None]:
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    body = json.dumps(
        {
            "model": model,
            "prompt": prompt,
            "max_tokens": max_tokens,
            "temperature": 0.0,
            "top_p": 1.0,
            "stream": True,
        }
    )

    connection.request(
        "POST",
        "/v1/completions",
        body=body,
        headers={"Content-Type": "application/json"},
    )
    response = connection.getresponse()
    if response.status != 200:
        detail = response.read().decode(errors="replace")
        connection.close()
        raise AssertionError(f"SSE request failed: {response.status} {detail}")

    token_ids: list[int] = []
    finish_reason: str | None = None

    while True:
        line = response.readline()
        if not line:
            break
        text = line.decode().strip()
        if not text.startswith("data: "):
            continue
        payload = text[6:]
        if payload == "[DONE]":
            break
        event = json.loads(payload)
        choice = event["choices"][0]
        delta = choice.get("delta", {})
        token_id = delta.get("token_id")
        if isinstance(token_id, int) and token_id >= 0:
            token_ids.append(token_id)
        if choice.get("finish_reason") is not None:
            finish_reason = str(choice["finish_reason"])
    connection.close()
    return token_ids, finish_reason


def open_sse(port: int, model: str, prompt: str, max_tokens: int):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    body = json.dumps(
        {
            "model": model,
            "prompt": prompt,
            "max_tokens": max_tokens,
            "temperature": 0.0,
            "top_p": 1.0,
            "stream": True,
        }
    )

    connection.request(
        "POST",
        "/v1/completions",
        body=body,
        headers={"Content-Type": "application/json"},
    )
    response = connection.getresponse()
    if response.status != 200:
        detail = response.read().decode(errors="replace")
        connection.close()
        raise AssertionError(f"SSE request failed: {response.status} {detail}")

    return connection, response


def finish_sse(connection, response) -> tuple[list[int], str | None]:
    token_ids: list[int] = []
    finish_reason: str | None = None

    while True:
        line = response.readline()
        if not line:
            break
        text = line.decode().strip()
        if not text.startswith("data: "):
            continue
        payload = text[6:]
        if payload == "[DONE]":
            break
        event = json.loads(payload)
        choice = event["choices"][0]
        delta = choice.get("delta", {})
        token_id = delta.get("token_id")
        if isinstance(token_id, int) and token_id >= 0:
            token_ids.append(token_id)
        if choice.get("finish_reason") is not None:
            finish_reason = str(choice["finish_reason"])
    connection.close()
    return token_ids, finish_reason


def children_of(pid: int) -> list[int]:
    try:
        raw = Path(f"/proc/{pid}/task/{pid}/children").read_text()
    except OSError:
        return []

    return [int(value) for value in raw.split()]


def main() -> None:
    server_path = runfile("src/batchwright")
    worker_path = runfile("python/worker")

    temp = tempfile.TemporaryDirectory(prefix="batchwright-batch-smoke-")
    model_dir = Path(temp.name) / "model"
    fixture = build_fixture_model(model_dir)
    port = free_port()

    worker_specs = []
    for worker_id in ("serial", "batched"):
        worker_config = Path(temp.name) / f"worker-{worker_id}.yaml"
        worker_config.write_text(
            "\n".join(
                [
                    "model:",
                    f"  id: {worker_id}",
                    f"  path: {fixture.path}",
                    "  device: cpu",
                    "  dtype: float32",
                    "  max_model_len: 64",
                    "transport:",
                    "  kind: stdio",
                ]
            )
        )
        worker_specs.append((worker_id, worker_config))

    config = {
        "server": {
            "listen": f"127.0.0.1:{port}",
            "shutdown_grace_ms": 3000,
        },
        "workers": {
            f"{worker_id}-worker": {
                "type": "native",
                "command": [str(worker_path), "serve", "--config", str(worker_config)],
                "max_rpc_frame_bytes": 1_048_576,
            }
            for worker_id, worker_config in worker_specs
        },
        "models": [
            model_config(
                "serial",
                "serial-worker",
                mode="serial",
                max_active=1,
                max_waiting=2,
                max_prefill=64,
                max_decode=1,
            ),
            model_config(
                "batched",
                "batched-worker",
                mode="batched",
                max_active=3,
                max_waiting=8,
                max_prefill=64,
                max_decode=3,
            ),
        ],
    }
    config_path = Path(temp.name) / "config.json"
    config_path.write_text(json.dumps(config))

    log_path = Path(temp.name) / "server.log"
    log = log_path.open("w")

    server = subprocess.Popen(
        [str(server_path), "serve", "--config", str(config_path)],
        stdout=subprocess.DEVNULL,
        stderr=log,
        start_new_session=True,
    )

    try:
        wait_health(port, timeout=30)
        wait_ready(port, "serial")
        wait_ready(port, "batched")

        serial_tokens, serial_finish = sse_tokens(port, "serial", "abcdef", 4)
        batched_tokens, batched_finish = sse_tokens(port, "batched", "abcdef", 4)
        assert serial_finish == "length", serial_finish
        assert batched_finish == "length", batched_finish
        assert serial_tokens == batched_tokens, (serial_tokens, batched_tokens)

        prompts = ["alpha", "beta", "gamma"]
        with ThreadPoolExecutor(max_workers=3) as executor:
            futures = [
                executor.submit(sse_tokens, port, "batched", prompt, 4) for prompt in prompts
            ]
            concurrent = [future.result(timeout=30) for future in futures]
        assert all(len(tokens) == 4 for tokens, _ in concurrent), concurrent
        assert all(finish == "length" for _, finish in concurrent), concurrent

        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        connection.request("GET", "/metrics")
        metrics_response = connection.getresponse()
        assert metrics_response.status == 200
        metrics_text = metrics_response.read().decode()
        connection.close()
        assert 'batchwright_decode_batch_size_max{model="batched"} 3' in metrics_text, metrics_text

        # Two active requests with different lengths: the shorter retires first.
        with ThreadPoolExecutor(max_workers=2) as executor:
            short = executor.submit(sse_tokens, port, "batched", "short", 2)
            long = executor.submit(sse_tokens, port, "batched", "longer", 6)
            short_tokens, short_finish = short.result(timeout=30)
            long_tokens, long_finish = long.result(timeout=30)
        assert len(short_tokens) == 2 and short_finish == "length"
        assert len(long_tokens) == 6 and long_finish == "length"

        # Dropping a streaming client releases its active capacity.
        dropped_conn, dropped_response = open_sse(port, "batched", "cancel-me", 32)
        first = dropped_response.readline()
        assert first.startswith(b"data: "), first
        dropped_conn.close()
        time.sleep(0.2)

        after_tokens, after_finish = sse_tokens(port, "batched", "after-cancel", 2)
        assert len(after_tokens) == 2 and after_finish == "length"

        # Kill one worker while both model streams are active. The healthy
        # model's stream must still complete.
        def first_token_line(connection, response):
            line = response.readline()
            assert line.startswith(b"data: "), line
            payload = line.decode().strip()[6:]
            if payload == "[DONE]":
                return None
            event = json.loads(payload)
            token_id = event["choices"][0].get("delta", {}).get("token_id")
            return token_id if isinstance(token_id, int) and token_id >= 0 else None

        serial_conn, serial_response = open_sse(port, "serial", "kill-serial", 24)
        serial_first_token = first_token_line(serial_conn, serial_response)
        batched_conn, batched_response = open_sse(port, "batched", "kill-batched", 24)
        batched_first_token = first_token_line(batched_conn, batched_response)
        first_tokens = {"serial": serial_first_token, "batched": batched_first_token}
        results: dict[str, object] = {}

        def read_remaining(name, connection, response):
            try:
                results[name] = finish_sse(connection, response)
            except Exception as error:  # noqa: BLE001 - killed model may fail
                results[name] = error

        serial_thread = threading.Thread(
            target=read_remaining,
            args=("serial", serial_conn, serial_response),
            daemon=True,
        )
        batched_thread = threading.Thread(
            target=read_remaining,
            args=("batched", batched_conn, batched_response),
            daemon=True,
        )
        serial_thread.start()
        batched_thread.start()
        deadline = time.monotonic() + 3
        child_pids: list[int] = []
        while time.monotonic() < deadline:
            child_pids = children_of(server.pid)
            if len(child_pids) >= 2:
                break
            time.sleep(0.05)
        assert len(child_pids) >= 2, child_pids
        os.kill(child_pids[0], signal.SIGKILL)
        serial_thread.join(timeout=30)
        batched_thread.join(timeout=30)
        status_serial, _ = wait_http(port, "/readyz?model=serial", timeout=5)
        status_batched, _ = wait_http(port, "/readyz?model=batched", timeout=5)
        if status_serial == 200:
            survivor = "serial"
        elif status_batched == 200:
            survivor = "batched"
        else:
            raise AssertionError("both models became unready")
        assert survivor in results, results
        survivor_result = results[survivor]
        assert not isinstance(survivor_result, Exception), (survivor, survivor_result)
        survivor_tokens, survivor_finish = survivor_result  # type: ignore[misc]
        first_token = first_tokens[survivor]
        if first_token is not None:
            survivor_tokens = [first_token, *survivor_tokens]
        assert len(survivor_tokens) == 24, (survivor, survivor_tokens)
        assert survivor_finish == "length"

        assert server.poll() is None, server.returncode
        os.kill(server.pid, signal.SIGTERM)
        assert server.wait(timeout=15) == 0
    finally:
        if server.poll() is None:
            os.killpg(server.pid, signal.SIGTERM)
            try:
                server.wait(timeout=15)
            except subprocess.TimeoutExpired:
                os.killpg(server.pid, signal.SIGKILL)
                server.wait(timeout=5)
        log.close()
        if server.returncode not in (0, -signal.SIGTERM):
            sys.stderr.write(log_path.read_text())
        temp.cleanup()


if __name__ == "__main__":
    main()
