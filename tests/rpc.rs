use std::io::{self, Cursor, Read};

use batchwright::batchwright_capnp::envelope;
use batchwright::rpc::{
    read_envelope, read_envelope_payload, read_frame, write_envelope, write_frame, RpcError,
    DEFAULT_MAX_FRAME_BYTES, PROTOCOL_VERSION,
};
use capnp::message::{Builder, HeapAllocator, ReaderOptions};

fn hello_message(model_id: &str, version: u16) -> Builder<HeapAllocator> {
    let mut message = Builder::new_default();
    {
        let mut envelope = message.init_root::<envelope::Builder>();
        envelope.set_version(version);
        envelope.set_request_id(7);
        envelope.set_sequence_id(3);
        envelope.set_event_seq(0);
        envelope.set_model_id(model_id);

        let mut hello = envelope.init_hello();
        hello.set_model_path("/tmp/model");
        hello.set_model_id(model_id);
        hello.set_device("cpu");
        hello.set_dtype("float32");
        hello.set_max_model_len(64);
    }
    message
}

fn encoded_message(message: &Builder<HeapAllocator>) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_envelope(&mut bytes, message, DEFAULT_MAX_FRAME_BYTES).unwrap();
    bytes
}

fn payload_of(message: &Builder<HeapAllocator>) -> Vec<u8> {
    let encoded = encoded_message(message);
    encoded[4..].to_vec()
}

fn expect_error<T>(result: Result<T, RpcError>) -> RpcError {
    match result {
        Ok(_) => panic!("expected an RPC error"),
        Err(error) => error,
    }
}

struct ChunkedReader {
    data: Vec<u8>,
    position: usize,
    chunk_size: usize,
}

impl Read for ChunkedReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.data.len() {
            return Ok(0);
        }

        let remaining = self.data.len() - self.position;
        let count = remaining.min(buffer.len()).min(self.chunk_size);
        buffer[..count].copy_from_slice(&self.data[self.position..self.position + count]);
        self.position += count;
        Ok(count)
    }
}

#[test]
fn envelope_round_trip() {
    let encoded = encoded_message(&hello_message("fixture-model", PROTOCOL_VERSION));

    let message = read_envelope(
        &mut Cursor::new(encoded),
        DEFAULT_MAX_FRAME_BYTES,
        Some("fixture-model"),
    )
    .unwrap();
    let envelope = message.get_root::<envelope::Reader>().unwrap();
    assert_eq!(envelope.get_version(), PROTOCOL_VERSION);
    assert_eq!(envelope.get_request_id(), 7);

    let hello = match envelope.which().unwrap() {
        envelope::Which::Hello(hello) => hello.unwrap(),
        _ => panic!("expected hello union"),
    };
    assert_eq!(hello.get_model_id().unwrap(), "fixture-model");
}

#[test]
fn fragmented_and_coalesced_frames_are_read() {
    let encoded = encoded_message(&hello_message("fixture-model", PROTOCOL_VERSION));
    let mut stream = ChunkedReader {
        data: [encoded.clone(), encoded].concat(),
        position: 0,
        chunk_size: 1,
    };

    for _ in 0..2 {
        let message =
            read_envelope(&mut stream, DEFAULT_MAX_FRAME_BYTES, Some("fixture-model")).unwrap();
        let envelope = message.get_root::<envelope::Reader>().unwrap();

        assert_eq!(envelope.get_request_id(), 7);
    }
}

#[test]
fn empty_frame_is_rejected() {
    let error = read_frame(&mut Cursor::new([0u8; 4]), DEFAULT_MAX_FRAME_BYTES).unwrap_err();

    assert!(matches!(error, RpcError::EmptyFrame));
}

#[test]
fn oversized_frame_is_rejected_before_body_read() {
    let mut bytes = ((DEFAULT_MAX_FRAME_BYTES + 1) as u32)
        .to_be_bytes()
        .to_vec();
    bytes.extend_from_slice(&[1, 2, 3]);

    let error = read_frame(&mut Cursor::new(bytes), DEFAULT_MAX_FRAME_BYTES).unwrap_err();

    assert!(matches!(error, RpcError::FrameTooLarge { .. }));
}

#[test]
fn oversized_write_is_rejected() {
    let mut out = Vec::new();

    let error = write_frame(
        &mut out,
        &vec![0u8; DEFAULT_MAX_FRAME_BYTES + 1],
        DEFAULT_MAX_FRAME_BYTES,
    )
    .unwrap_err();

    assert!(matches!(error, RpcError::FrameTooLarge { .. }));
}

#[test]
fn truncated_frame_is_rejected() {
    let mut bytes = 64u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(&[1, 2, 3]);

    let error = read_frame(&mut Cursor::new(bytes), DEFAULT_MAX_FRAME_BYTES).unwrap_err();

    assert!(matches!(error, RpcError::Io(_)));
}

#[test]
fn unsupported_version_is_rejected() {
    let encoded = encoded_message(&hello_message("fixture-model", PROTOCOL_VERSION + 1));

    let error = expect_error(read_envelope(
        &mut Cursor::new(encoded),
        DEFAULT_MAX_FRAME_BYTES,
        Some("fixture-model"),
    ));

    assert!(matches!(error, RpcError::UnsupportedVersion(_)));
}

#[test]
fn model_id_mismatch_is_rejected() {
    let encoded = encoded_message(&hello_message("fixture-model", PROTOCOL_VERSION));

    let error = expect_error(read_envelope(
        &mut Cursor::new(encoded),
        DEFAULT_MAX_FRAME_BYTES,
        Some("other-model"),
    ));

    assert!(matches!(error, RpcError::ModelMismatch { .. }));
}

#[test]
fn malformed_payload_is_rejected() {
    let mut bytes = 3u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(&[1, 2, 3]);

    let error = expect_error(read_envelope(
        &mut Cursor::new(bytes),
        DEFAULT_MAX_FRAME_BYTES,
        None,
    ));

    assert!(matches!(error, RpcError::Capnp(_)));
}

#[test]
fn traversal_limit_is_enforced() {
    let payload = payload_of(&hello_message("fixture-model", PROTOCOL_VERSION));
    let options = ReaderOptions {
        traversal_limit_in_words: Some(0),
        nesting_limit: 64,
    };

    assert!(read_envelope_payload(&payload, options, None).is_err());
}

#[test]
fn nesting_limit_is_enforced() {
    let payload = payload_of(&hello_message("fixture-model", PROTOCOL_VERSION));
    let options = ReaderOptions {
        traversal_limit_in_words: Some(1024),
        nesting_limit: 0,
    };

    assert!(read_envelope_payload(&payload, options, None).is_err());
}
