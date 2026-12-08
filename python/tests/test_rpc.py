from __future__ import annotations

import io

import pytest
from batchwright_worker import rpc


class ChunkedBytesIO(io.BytesIO):
    def __init__(self, data: bytes, chunk_size: int):
        super().__init__(data)
        self._chunk_size = chunk_size

    def read(self, size: int = -1) -> bytes:
        if size < 0:
            size = self._chunk_size
        return super().read(min(size, self._chunk_size))


def hello_envelope(model_id: str = "fixture-model"):
    envelope = rpc.new_envelope(
        request_id=7,
        sequence_id=3,
        event_seq=0,
        model_id=model_id,
    )

    hello = envelope.init("hello")
    hello.modelPath = "/tmp/model"
    hello.modelId = model_id
    hello.device = "cpu"
    hello.dtype = "float32"
    hello.maxModelLen = 64
    return envelope


def encode(envelope) -> bytes:
    stream = io.BytesIO()
    rpc.write_envelope(stream, envelope)
    return stream.getvalue()


def test_envelope_round_trip() -> None:
    encoded = encode(hello_envelope())

    with rpc.read_envelope(
        io.BytesIO(encoded),
        expected_model_id="fixture-model",
    ) as envelope:
        assert envelope.version == rpc.PROTOCOL_VERSION
        assert envelope.requestId == 7
        assert envelope.which() == "hello"
        assert envelope.hello.modelPath == "/tmp/model"
        assert envelope.hello.maxModelLen == 64


def test_coalesced_frames() -> None:
    encoded = encode(hello_envelope())
    stream = io.BytesIO(encoded + encoded)

    for _ in range(2):
        with rpc.read_envelope(stream, expected_model_id="fixture-model") as envelope:
            assert envelope.requestId == 7


def test_fragmented_frames() -> None:
    encoded = encode(hello_envelope())
    stream = ChunkedBytesIO(encoded, 1)

    with rpc.read_envelope(stream, expected_model_id="fixture-model") as envelope:
        assert envelope.which() == "hello"


def test_empty_frame_is_rejected() -> None:
    with pytest.raises(rpc.EmptyFrame):
        rpc.read_frame(io.BytesIO(b"\x00\x00\x00\x00"))


def test_oversized_frame_is_rejected() -> None:
    size = rpc.DEFAULT_MAX_FRAME_BYTES + 1

    with pytest.raises(rpc.FrameTooLarge):
        rpc.read_frame(
            io.BytesIO(size.to_bytes(4, "big")),
            max_frame_bytes=rpc.DEFAULT_MAX_FRAME_BYTES,
        )


def test_oversized_write_is_rejected() -> None:
    with pytest.raises(rpc.FrameTooLarge):
        rpc.write_frame(
            io.BytesIO(),
            b"x" * (rpc.DEFAULT_MAX_FRAME_BYTES + 1),
        )


def test_truncated_frame_is_rejected() -> None:
    with pytest.raises(rpc.ProtocolError):
        rpc.read_frame(io.BytesIO((10).to_bytes(4, "big") + b"abc"))


def test_connection_closed_is_distinct() -> None:
    with pytest.raises(rpc.ConnectionClosed):
        rpc.read_frame(io.BytesIO())


def test_unsupported_version_is_rejected() -> None:
    envelope = hello_envelope()
    envelope.version = rpc.PROTOCOL_VERSION + 1

    with pytest.raises(rpc.UnsupportedVersion):
        with rpc.read_envelope(io.BytesIO(encode(envelope))):
            pass


def test_model_mismatch_is_rejected() -> None:
    with pytest.raises(rpc.ModelMismatch):
        with rpc.read_envelope(
            io.BytesIO(encode(hello_envelope())),
            expected_model_id="other-model",
        ):
            pass


def test_malformed_payload_is_rejected() -> None:
    payload = b"not-capnp"
    frame = len(payload).to_bytes(4, "big") + payload

    with pytest.raises(rpc.ProtocolError):
        with rpc.read_envelope(io.BytesIO(frame)):
            pass
