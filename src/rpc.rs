//! Framed Cap'n Proto transport for the worker protocol.

use std::io::{Cursor, Read, Write};

use capnp::message::{Builder, HeapAllocator, Reader, ReaderOptions};
use capnp::serialize::{self, OwnedSegments};
use thiserror::Error;

use crate::batchwright_capnp;

/// Protocol version understood by this crate.
pub const PROTOCOL_VERSION: u16 = 1;
/// Default maximum payload size for one framed message.
pub const DEFAULT_MAX_FRAME_BYTES: usize = 1_048_576;
/// Maximum Cap'n Proto nesting depth accepted from the wire.
pub const READER_NESTING_LIMIT: i32 = 64;

/// Errors produced by the framed RPC transport.
#[derive(Debug, Error)]
pub enum RpcError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("empty frame")]
    EmptyFrame,
    #[error("frame length {size} exceeds maximum {max}")]
    FrameTooLarge { size: usize, max: usize },
    #[error("unsupported protocol version {0}")]
    UnsupportedVersion(u16),
    #[error("model ID mismatch: expected {expected}, received {received}")]
    ModelMismatch { expected: String, received: String },
    #[error("Cap'n Proto decode error: {0}")]
    Capnp(#[from] capnp::Error),
    #[error("invalid UTF-8 in text field: {0}")]
    InvalidText(#[from] std::str::Utf8Error),
    #[error("unknown Cap'n Proto union variant: {0}")]
    UnknownUnion(#[from] capnp::NotInSchema),
    #[error("protocol error: {0}")]
    Protocol(String),
}

/// Reads one length-prefixed frame from `reader`.
pub fn read_frame<R: Read>(reader: &mut R, max_frame_bytes: usize) -> Result<Vec<u8>, RpcError> {
    let mut length_bytes = [0_u8; 4];
    reader.read_exact(&mut length_bytes)?;
    let size = u32::from_be_bytes(length_bytes) as usize;
    if size == 0 {
        return Err(RpcError::EmptyFrame);
    }

    if size > max_frame_bytes {
        return Err(RpcError::FrameTooLarge {
            size,
            max: max_frame_bytes,
        });
    }

    let mut payload = vec![0_u8; size];
    reader.read_exact(&mut payload)?;
    Ok(payload)
}

/// Writes one length-prefixed frame to `writer`.
pub fn write_frame<W: Write>(
    writer: &mut W,
    payload: &[u8],
    max_frame_bytes: usize,
) -> Result<(), RpcError> {
    if payload.is_empty() {
        return Err(RpcError::EmptyFrame);
    }

    if payload.len() > max_frame_bytes {
        return Err(RpcError::FrameTooLarge {
            size: payload.len(),
            max: max_frame_bytes,
        });
    }
    let size = u32::try_from(payload.len())
        .map_err(|_| RpcError::Protocol("frame does not fit in u32 length".into()))?;

    writer.write_all(&size.to_be_bytes())?;
    writer.write_all(payload)?;
    writer.flush()?;
    Ok(())
}

/// Writes a complete Cap'n Proto message as one framed payload.
pub fn write_envelope<W: Write>(
    writer: &mut W,
    message: &Builder<HeapAllocator>,
    max_frame_bytes: usize,
) -> Result<(), RpcError> {
    let mut payload = Vec::new();
    serialize::write_message(&mut payload, message)?;

    write_frame(writer, &payload, max_frame_bytes)
}

/// Default reader limits for untrusted worker messages.
pub fn reader_options() -> ReaderOptions {
    reader_options_for(DEFAULT_MAX_FRAME_BYTES)
}

/// Reader limits sized for one configured maximum frame.
pub fn reader_options_for(max_frame_bytes: usize) -> ReaderOptions {
    ReaderOptions {
        traversal_limit_in_words: Some(max_frame_bytes / 8 + 1024),
        nesting_limit: READER_NESTING_LIMIT,
    }
}

/// Serializes one envelope into a complete framed byte vector.
pub fn encode_envelope(
    message: &Builder<HeapAllocator>,
    max_frame_bytes: usize,
) -> Result<Vec<u8>, RpcError> {
    let mut encoded = Vec::new();
    write_envelope(&mut encoded, message, max_frame_bytes)?;
    Ok(encoded)
}

/// Reads, decodes, and validates one envelope from `reader`.
pub fn read_envelope<R: Read>(
    reader: &mut R,
    max_frame_bytes: usize,
    expected_model_id: Option<&str>,
) -> Result<Reader<OwnedSegments>, RpcError> {
    let payload = read_frame(reader, max_frame_bytes)?;
    read_envelope_payload(
        &payload,
        reader_options_for(max_frame_bytes),
        expected_model_id,
    )
}

/// Decodes and validates one already-framed envelope payload.
pub fn read_envelope_payload(
    payload: &[u8],
    options: ReaderOptions,
    expected_model_id: Option<&str>,
) -> Result<Reader<OwnedSegments>, RpcError> {
    let message = serialize::read_message(Cursor::new(payload), options)?;

    {
        let envelope = message.get_root::<batchwright_capnp::envelope::Reader>()?;
        let version = envelope.get_version();
        if version != PROTOCOL_VERSION {
            return Err(RpcError::UnsupportedVersion(version));
        }

        if let Some(expected) = expected_model_id {
            let received = envelope.get_model_id()?.to_string()?;
            if received != expected {
                return Err(RpcError::ModelMismatch {
                    expected: expected.to_owned(),
                    received,
                });
            }
        }
    }

    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trip() {
        let payload = b"hello";
        let mut encoded = Vec::new();
        write_frame(&mut encoded, payload, DEFAULT_MAX_FRAME_BYTES).unwrap();

        assert_eq!(&encoded[..4], &(payload.len() as u32).to_be_bytes());

        let decoded = read_frame(&mut Cursor::new(encoded), DEFAULT_MAX_FRAME_BYTES).unwrap();
        assert_eq!(decoded, payload);
    }
}
