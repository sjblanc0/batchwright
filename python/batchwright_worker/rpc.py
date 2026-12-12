"""Framed Cap'n Proto transport for the worker protocol."""

from __future__ import annotations

from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any, BinaryIO

import capnp

from batchwright_worker.schema import Envelope

PROTOCOL_VERSION = 1
DEFAULT_MAX_FRAME_BYTES = 1_048_576


class RpcError(Exception):
    """Base class for framed RPC failures."""


class ConnectionClosed(RpcError):
    """The peer closed the stream before the next frame."""


class EmptyFrame(RpcError):
    """A frame had a zero length."""


class FrameTooLarge(RpcError):
    """A frame exceeded the configured maximum."""


class UnsupportedVersion(RpcError):
    """The peer sent an unsupported protocol version."""


class ModelMismatch(RpcError):
    """The envelope named a different model than the worker loaded."""


class ProtocolError(RpcError):
    """The frame or envelope violated the protocol."""


def _read_exact(stream: BinaryIO, size: int) -> bytes:
    chunks: list[bytes] = []
    remaining = size

    while remaining:
        chunk = stream.read(remaining)
        if not chunk:
            if not chunks:
                raise ConnectionClosed("stream closed")
            raise ProtocolError("stream ended inside a frame")
        chunks.append(chunk)
        remaining -= len(chunk)

    return b"".join(chunks)


def read_frame(stream: BinaryIO, max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES) -> bytes:
    """Read one length-prefixed frame from a binary stream."""
    try:
        length_bytes = _read_exact(stream, 4)
    except ConnectionClosed:
        raise

    size = int.from_bytes(length_bytes, "big")
    if size == 0:
        raise EmptyFrame("zero-length frame")

    if size > max_frame_bytes:
        raise FrameTooLarge(f"frame length {size} exceeds maximum {max_frame_bytes}")

    return _read_exact(stream, size)


def write_frame(
    stream: BinaryIO,
    payload: bytes,
    max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES,
) -> None:
    """Write one length-prefixed frame to a binary stream."""
    if not payload:
        raise EmptyFrame("zero-length frame")

    if len(payload) > max_frame_bytes:
        raise FrameTooLarge(f"frame length {len(payload)} exceeds maximum {max_frame_bytes}")

    stream.write(len(payload).to_bytes(4, "big"))
    stream.write(payload)
    stream.flush()


def new_envelope(
    *,
    request_id: int = 0,
    sequence_id: int = 0,
    event_seq: int = 0,
    model_id: str = "",
) -> Any:
    """Create a builder with the common envelope fields populated."""
    envelope = Envelope.new_message()
    envelope.version = PROTOCOL_VERSION
    envelope.requestId = request_id
    envelope.sequenceId = sequence_id
    envelope.eventSeq = event_seq
    envelope.modelId = model_id
    return envelope


def write_envelope(
    stream: BinaryIO,
    envelope: Any,
    max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES,
) -> None:
    """Serialize and write one envelope using the framed transport."""
    write_frame(stream, envelope.to_bytes(), max_frame_bytes)


@contextmanager
def read_envelope_payload(
    payload: bytes,
    *,
    expected_model_id: str | None = None,
) -> Iterator[Any]:
    """Parse and validate one already-framed envelope payload."""
    try:
        context = Envelope.from_bytes(payload)
        envelope = context.__enter__()
    except (capnp.KjException, TypeError, ValueError) as exc:
        raise ProtocolError(f"malformed Cap'n Proto envelope: {exc}") from exc

    try:
        if envelope.version != PROTOCOL_VERSION:
            raise UnsupportedVersion(f"unsupported protocol version {envelope.version}")

        if expected_model_id is not None and envelope.modelId != expected_model_id:
            raise ModelMismatch(
                f"model ID mismatch: expected {expected_model_id!r}, received {envelope.modelId!r}"
            )

        yield envelope
    finally:
        context.__exit__(None, None, None)


@contextmanager
def read_envelope(
    stream: BinaryIO,
    *,
    max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES,
    expected_model_id: str | None = None,
) -> Iterator[Any]:
    """Read and validate one envelope, yielding a pycapnp reader."""
    payload = read_frame(stream, max_frame_bytes)
    with read_envelope_payload(payload, expected_model_id=expected_model_id) as envelope:
        yield envelope


def encode_envelope(envelope: Any, max_frame_bytes: int = DEFAULT_MAX_FRAME_BYTES) -> bytes:
    """Serialize one envelope into a complete framed payload."""
    payload = envelope.to_bytes()
    if not payload:
        raise EmptyFrame("zero-length frame")

    if len(payload) > max_frame_bytes:
        raise FrameTooLarge(f"frame length {len(payload)} exceeds maximum {max_frame_bytes}")

    return len(payload).to_bytes(4, "big") + payload
