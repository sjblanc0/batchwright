use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;
use std::time::Duration;

use batchwright::config::TlsClientConfig;
use batchwright::transport::{connect_tcp, FrameTransport, TransportError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

#[tokio::test]
async fn frame_transport_round_trip() {
    let (left, right) = tokio::io::duplex(64);
    let (left_read, left_write) = tokio::io::split(left);
    let (right_read, right_write) = tokio::io::split(right);
    let mut sender = FrameTransport::new(Box::new(left_read), Box::new(left_write), 32);
    let mut receiver = FrameTransport::new(Box::new(right_read), Box::new(right_write), 32);

    sender.write_frame(b"hello").await.unwrap();
    assert_eq!(receiver.read_frame().await.unwrap(), b"hello");
    sender.write_frame(b"second").await.unwrap();
    assert_eq!(receiver.read_frame().await.unwrap(), b"second");
}

#[tokio::test]
async fn frame_transport_rejects_oversized_frames() {
    let (left, right) = tokio::io::duplex(64);
    let (left_read, left_write) = tokio::io::split(left);
    let (right_read, right_write) = tokio::io::split(right);
    let mut sender = FrameTransport::new(Box::new(left_read), Box::new(left_write), 64);
    let mut receiver = FrameTransport::new(Box::new(right_read), Box::new(right_write), 32);

    sender.write_frame(&[0_u8; 33]).await.unwrap();
    let error = receiver.read_frame().await.unwrap_err();
    assert!(matches!(error, TransportError::FrameTooLarge { .. }));

    let (left, right) = tokio::io::duplex(64);
    let (left_read, left_write) = tokio::io::split(left);
    let (right_read, right_write) = tokio::io::split(right);
    let mut sender = FrameTransport::new(Box::new(left_read), Box::new(left_write), 32);
    let _receiver = FrameTransport::new(Box::new(right_read), Box::new(right_write), 32);

    let error = sender.write_frame(&[0_u8; 33]).await.unwrap_err();
    assert!(matches!(error, TransportError::FrameTooLarge { .. }));
}

#[tokio::test]
async fn tcp_connect_completes_auth_and_transfers_frames() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut line = Vec::new();
        loop {
            let mut byte = [0_u8; 1];
            stream.read_exact(&mut byte).await.unwrap();
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        assert_eq!(line, b"BATCHWRIGHT-AUTH secret");
        stream.write_all(b"OK\n").await.unwrap();
        let mut length = [0_u8; 4];
        stream.read_exact(&mut length).await.unwrap();
        let size = u32::from_be_bytes(length) as usize;
        let mut payload = vec![0_u8; size];
        stream.read_exact(&mut payload).await.unwrap();
        stream.write_all(&length).await.unwrap();
        stream.write_all(&payload).await.unwrap();
    });

    let mut client = connect_tcp(
        &address.ip().to_string(),
        address.port(),
        Duration::from_secs(2),
        Some("secret"),
        None,
        1024,
    )
    .await
    .unwrap();

    client.write_frame(b"ping").await.unwrap();
    assert_eq!(client.read_frame().await.unwrap(), b"ping");
    server.await.unwrap();
}

#[tokio::test]
async fn tcp_auth_failure_is_reported() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buffer = [0_u8; 64];
        let _ = stream.read(&mut buffer).await.unwrap();
        stream.write_all(b"ERR\n").await.unwrap();
    });

    let error = match connect_tcp(
        &address.ip().to_string(),
        address.port(),
        Duration::from_secs(2),
        Some("wrong"),
        None,
        1024,
    )
    .await
    {
        Ok(_) => panic!("authentication unexpectedly succeeded"),
        Err(error) => error,
    };
    assert!(matches!(error, TransportError::Authentication));

    server.await.unwrap();
}

fn certificate_files(
    directory: &std::path::Path,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let ca = directory.join("ca.pem");
    let ca_key = directory.join("ca.key");
    let cert = directory.join("cert.pem");
    let key = directory.join("key.pem");
    let request = directory.join("server.csr");
    let run = |args: &[&str]| {
        let output = std::process::Command::new("openssl")
            .args(args)
            .output()
            .expect("openssl");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        ca_key.to_str().unwrap(),
        "-out",
        ca.to_str().unwrap(),
        "-days",
        "1",
        "-subj",
        "/CN=Batchwright Test CA",
    ]);

    run(&[
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        key.to_str().unwrap(),
        "-out",
        request.to_str().unwrap(),
        "-subj",
        "/CN=localhost",
        "-addext",
        "subjectAltName=DNS:localhost,IP:127.0.0.1",
    ]);

    run(&[
        "x509",
        "-req",
        "-in",
        request.to_str().unwrap(),
        "-CA",
        ca.to_str().unwrap(),
        "-CAkey",
        ca_key.to_str().unwrap(),
        "-CAcreateserial",
        "-out",
        cert.to_str().unwrap(),
        "-days",
        "1",
        "-copy_extensions",
        "copy",
    ]);
    (ca, cert, key)
}

fn server_config(cert: &std::path::Path, key: &std::path::Path) -> ServerConfig {
    let certs: Vec<CertificateDer<'static>> =
        rustls_pemfile::certs(&mut BufReader::new(File::open(cert).unwrap()))
            .collect::<Result<_, _>>()
            .unwrap();
    let key: PrivateKeyDer<'static> =
        rustls_pemfile::private_key(&mut BufReader::new(File::open(key).unwrap()))
            .unwrap()
            .unwrap();

    let provider = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider();
    ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap()
}

#[tokio::test]
async fn tls_connect_and_transfer_frames() {
    let directory = tempfile::tempdir().unwrap();
    let (ca, cert, key) = certificate_files(directory.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_config(&cert, &key)));
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = acceptor.accept(stream).await.unwrap();
        let mut length = [0_u8; 4];
        stream.read_exact(&mut length).await.unwrap();
        let size = u32::from_be_bytes(length) as usize;
        let mut payload = vec![0_u8; size];
        stream.read_exact(&mut payload).await.unwrap();
        stream.write_all(&length).await.unwrap();
        stream.write_all(&payload).await.unwrap();
    });

    let mut client = connect_tcp(
        "127.0.0.1",
        address.port(),
        Duration::from_secs(2),
        None,
        Some(&TlsClientConfig {
            ca_path: ca,
            cert_path: None,
            key_path: None,
            server_name: Some("localhost".into()),
        }),
        1024,
    )
    .await
    .unwrap();

    client.write_frame(b"tls-ping").await.unwrap();
    assert_eq!(client.read_frame().await.unwrap(), b"tls-ping");
    server.await.unwrap();
}
