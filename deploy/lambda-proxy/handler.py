"""Optional non-streaming Lambda edge proxy for a Rust Batchwright control plane."""

from __future__ import annotations

import json
import os
from typing import Any
from urllib import error, request

MAX_BODY_BYTES = 1_048_576
DEFAULT_TIMEOUT_SECONDS = 20


def _response(status: int, body: dict[str, Any]) -> dict[str, Any]:
    return {
        "statusCode": status,
        "headers": {"content-type": "application/json"},
        "body": json.dumps(body, separators=(",", ":")),
    }


def _error(status: int, code: str, message: str) -> dict[str, Any]:
    return _response(status, {"error": {"code": code, "message": message}})


def _body(event: dict[str, Any]) -> bytes:
    body = event.get("body")
    if body is None:
        raise ValueError("missing request body")

    if event.get("isBase64Encoded"):
        import base64

        return base64.b64decode(body, validate=True)

    if isinstance(body, str):
        return body.encode()
    if isinstance(body, bytes):
        return body
    raise ValueError("request body must be a string or bytes")


def lambda_handler(event: dict[str, Any], _context: Any) -> dict[str, Any]:
    upstream = os.environ.get("BATCHWRIGHT_UPSTREAM_URL")
    if not upstream:
        return _error(500, "internal_error", "The proxy is not configured.")

    try:
        payload = _body(event)
    except (ValueError, TypeError):
        return _error(400, "invalid_request", "The request body is invalid.")

    if len(payload) > MAX_BODY_BYTES:
        return _error(413, "request_too_large", "The request body is too large.")

    try:
        data = json.loads(payload)
    except json.JSONDecodeError:
        return _error(400, "invalid_request", "The request body is not valid JSON.")

    if data.get("stream"):
        return _error(422, "unsupported_capability", "This proxy is non-streaming only.")

    headers = {"content-type": "application/json"}
    token = os.environ.get("BATCHWRIGHT_UPSTREAM_TOKEN")
    if token:
        headers["authorization"] = f"Bearer {token}"

    timeout = float(os.environ.get("BATCHWRIGHT_UPSTREAM_TIMEOUT_SECONDS", DEFAULT_TIMEOUT_SECONDS))

    req = request.Request(
        f"{upstream.rstrip('/')}/v1/completions",
        data=payload,
        headers=headers,
        method="POST",
    )

    try:
        with request.urlopen(req, timeout=timeout) as response:
            body = response.read()
            return _response(response.status, json.loads(body))
    except error.HTTPError as exc:
        return _response(exc.code, json.loads(exc.read() or b"{}"))
    except TimeoutError:
        return _error(504, "upstream_timeout", "The upstream request timed out.")
    except (error.URLError, OSError):
        return _error(502, "upstream_error", "The upstream request failed.")
