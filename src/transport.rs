//! Framed worker transport over stdio or a private TCP connection.

use std::fs;
use std::io::{self, BufReader};
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use crate::config::TlsClientConfig;

const MAX_AUTH_LINE_BYTES: usize = 512;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("transport I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("empty frame")]
    EmptyFrame,
    #[error("frame length {size} exceeds maximum {max}")]
    FrameTooLarge { size: usize, max: usize },
    #[error("peer closed the connection")]
    Closed,
    #[error("connection timed out")]
    Timeout,
    #[error("worker authentication failed")]
    Authentication,
    #[error("worker TLS configuration failed: {0}")]
    Tls(String),
}

/// One framed byte stream split into independent read and write halves.
pub struct FrameTransport {
    reader: Box<dyn AsyncRead + Unpin + Send>,
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    max_frame_bytes: usize,
}

impl FrameTransport {
    pub fn new(
        reader: Box<dyn AsyncRead + Unpin + Send>,
        writer: Box<dyn AsyncWrite + Unpin + Send>,
        max_frame_bytes: usize,
    ) -> Self {
        Self {
            reader,
            writer,
            max_frame_bytes,
        }
    }

    pub fn into_halves(
        self,
    ) -> (
        Box<dyn AsyncRead + Unpin + Send>,
        Box<dyn AsyncWrite + Unpin + Send>,
    ) {
        (self.reader, self.writer)
    }

    pub async fn read_frame(&mut self) -> Result<Vec<u8>, TransportError> {
        let mut length = [0_u8; 4];
        match self.reader.read_exact(&mut length).await {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(TransportError::Closed);
            }
            Err(error) => return Err(error.into()),
        }
        let size = u32::from_be_bytes(length) as usize;

        if size == 0 {
            return Err(TransportError::EmptyFrame);
        }

        if size > self.max_frame_bytes {
            return Err(TransportError::FrameTooLarge {
                size,
                max: self.max_frame_bytes,
            });
        }

        let mut payload = vec![0_u8; size];
        self.reader.read_exact(&mut payload).await?;
        Ok(payload)
    }

    pub async fn write_frame(&mut self, payload: &[u8]) -> Result<(), TransportError> {
        if payload.is_empty() {
            return Err(TransportError::EmptyFrame);
        }

        if payload.len() > self.max_frame_bytes {
            return Err(TransportError::FrameTooLarge {
                size: payload.len(),
                max: self.max_frame_bytes,
            });
        }

        let size = u32::try_from(payload.len())
            .map_err(|_| TransportError::Tls("frame does not fit in u32".into()))?;

        self.writer.write_all(&size.to_be_bytes()).await?;
        self.writer.write_all(payload).await?;
        self.writer.flush().await?;
        Ok(())
    }
}

/// Connect to a remote worker and complete the optional bearer-token prelude.
pub async fn connect_tcp(
    host: &str,
    port: u16,
    connect_timeout: Duration,
    auth_token: Option<&str>,
    tls: Option<&TlsClientConfig>,
    max_frame_bytes: usize,
) -> Result<FrameTransport, TransportError> {
    let address = format!("{host}:{port}");
    let stream = timeout(connect_timeout, TcpStream::connect(address))
        .await
        .map_err(|_| TransportError::Timeout)??;
    stream.set_nodelay(true).ok();

    if let Some(tls) = tls {
        let config = client_config(tls)?;
        let server_name = tls.server_name.as_deref().unwrap_or(host);
        let server_name = ServerName::try_from(server_name.to_owned())
            .map_err(|_| TransportError::Tls("invalid TLS server name".into()))?;

        let mut stream = TlsConnector::from(Arc::new(config))
            .connect(server_name, stream)
            .await
            .map_err(|error| TransportError::Tls(format!("TLS handshake failed: {error}")))?;

        if let Some(token) = auth_token {
            authenticate(&mut stream, token).await?;
        }
        stream.flush().await?;

        let (reader, writer) = tokio::io::split(stream);
        return Ok(FrameTransport::new(
            Box::new(reader),
            Box::new(writer),
            max_frame_bytes,
        ));
    }

    let mut stream = stream;
    if let Some(token) = auth_token {
        authenticate(&mut stream, token).await?;
    }

    stream.flush().await?;

    let (reader, writer) = stream.into_split();
    Ok(FrameTransport::new(
        Box::new(reader),
        Box::new(writer),
        max_frame_bytes,
    ))
}

async fn authenticate<S>(stream: &mut S, token: &str) -> Result<(), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let line = format!("BATCHWRIGHT-AUTH {token}\n");
    stream.write_all(line.as_bytes()).await?;
    stream.flush().await?;

    let mut response = Vec::new();
    while response.len() < MAX_AUTH_LINE_BYTES {
        let mut byte = [0_u8; 1];
        let count = stream.read(&mut byte).await?;
        if count == 0 {
            return Err(TransportError::Authentication);
        }
        if byte[0] == b'\n' {
            break;
        }
        response.push(byte[0]);
    }

    let response = String::from_utf8_lossy(&response);
    if response.trim_end() != "OK" {
        return Err(TransportError::Authentication);
    }
    Ok(())
}

fn client_config(tls: &TlsClientConfig) -> Result<ClientConfig, TransportError> {
    let mut roots = RootCertStore::empty();

    let ca_bytes = fs::read(&tls.ca_path)
        .map_err(|error| TransportError::Tls(format!("cannot read TLS CA: {error}")))?;
    let ca_certs = rustls_pemfile::certs(&mut BufReader::new(ca_bytes.as_slice()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| TransportError::Tls(format!("invalid TLS CA: {error}")))?;

    if ca_certs.is_empty() {
        return Err(TransportError::Tls(
            "TLS CA file contains no certificates".into(),
        ));
    }

    let (added, _ignored) = roots.add_parsable_certificates(ca_certs);
    if added == 0 {
        return Err(TransportError::Tls(
            "TLS CA file contains no valid certificates".into(),
        ));
    }

    let provider = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider();
    let builder = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|error| TransportError::Tls(format!("TLS versions failed: {error}")))?
        .with_root_certificates(roots);
    match (&tls.cert_path, &tls.key_path) {
        (Some(cert_path), Some(key_path)) => {
            let cert_bytes = fs::read(cert_path).map_err(|error| {
                TransportError::Tls(format!("cannot read client cert: {error}"))
            })?;
            let certs = rustls_pemfile::certs(&mut BufReader::new(cert_bytes.as_slice()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| TransportError::Tls(format!("invalid client cert: {error}")))?;

            let key_bytes = fs::read(key_path)
                .map_err(|error| TransportError::Tls(format!("cannot read client key: {error}")))?;
            let key = rustls_pemfile::private_key(&mut BufReader::new(key_bytes.as_slice()))
                .map_err(|error| TransportError::Tls(format!("invalid client key: {error}")))?
                .ok_or_else(|| TransportError::Tls("client key file contains no key".into()))?;

            builder
                .with_client_auth_cert(certs, key)
                .map_err(|error| TransportError::Tls(format!("invalid client identity: {error}")))
        }
        (None, None) => Ok(builder.with_no_client_auth()),
        _ => Err(TransportError::Tls(
            "TLS cert_path and key_path must be set together".into(),
        )),
    }
}

pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_frame_bytes: usize,
) -> Result<Vec<u8>, TransportError> {
    let mut length = [0_u8; 4];
    reader.read_exact(&mut length).await?;
    let size = u32::from_be_bytes(length) as usize;
    if size == 0 {
        return Err(TransportError::EmptyFrame);
    }

    if size > max_frame_bytes {
        return Err(TransportError::FrameTooLarge {
            size,
            max: max_frame_bytes,
        });
    }

    let mut payload = vec![0_u8; size];
    reader.read_exact(&mut payload).await?;
    Ok(payload)
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
    max_frame_bytes: usize,
) -> Result<(), TransportError> {
    if payload.is_empty() {
        return Err(TransportError::EmptyFrame);
    }

    if payload.len() > max_frame_bytes {
        return Err(TransportError::FrameTooLarge {
            size: payload.len(),
            max: max_frame_bytes,
        });
    }
    let size = u32::try_from(payload.len())
        .map_err(|_| TransportError::Tls("frame does not fit in u32".into()))?;

    writer.write_all(&size.to_be_bytes()).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}
