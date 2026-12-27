//! TLS key exchange: CAVS clients and servers agree on the hybrid
//! post-quantum group X25519MLKEM768 with each other, and still connect to a
//! peer that only offers classical X25519.
//!
//! The server under test is the real `cavs-server` binary, reached with a
//! rustls client on `cavs_fetch::tls_provider()` — the provider every CAVS
//! agent is built on. The client under test is the real `cavs-client` binary;
//! its agent cannot say what it negotiated, so it talks to a one-shot rustls
//! server here that records the group.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;

use rustls::crypto::{aws_lc_rs, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, NamedGroup, RootCertStore, ServerConfig};

fn bin(name: &str) -> PathBuf {
    // Same lookup as streaming.rs: the first profile directory above this
    // test binary that holds `name`.
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no {name:?} binary above {}: build it first (cargo build --workspace --bins)",
                exe.display()
            )
        })
}

struct ServerGuard(Child);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// aws-lc-rs restricted to classical X25519: a peer without post-quantum
/// support.
fn classical_only() -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        kx_groups: vec![aws_lc_rs::kx_group::X25519],
        ..aws_lc_rs::default_provider()
    })
}

/// Read until the end of an HTTP head; returns it as text.
fn read_head(stream: &mut impl Read) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => head.push(byte[0]),
            Err(e) => panic!("reading HTTP head: {e}"),
        }
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// GET `/api/assets` from `port` over TLS with `provider`, trusting `ca`.
/// Returns the status line and the key exchange group negotiated.
fn get_with(provider: Arc<CryptoProvider>, ca: &Path, port: u16) -> (String, NamedGroup) {
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(ca).unwrap() {
        roots.add(cert.unwrap()).unwrap();
    }
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from("127.0.0.1").unwrap();
    let conn = ClientConnection::new(Arc::new(config), name).unwrap();
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    tls.write_all(b"GET /api/assets HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .unwrap();
    let head = read_head(&mut tls);
    let status = head.lines().next().unwrap_or_default().to_string();
    let group = tls
        .conn
        .negotiated_key_exchange_group()
        .expect("handshake finished without a key exchange group")
        .name();
    (status, group)
}

#[test]
fn cavs_server_negotiates_post_quantum_key_exchange() {
    let dir = tempfile::tempdir().unwrap();
    let tls_dir = dir.path().join("tls");
    let mut child = Command::new(bin("cavs-server"))
        .args([
            "--store",
            dir.path().join("store").to_str().unwrap(),
            "--listen",
            "127.0.0.1:0",
            "--tls-self-signed",
            tls_dir.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to spawn cavs-server (tls)");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let _guard = ServerGuard(child);
    let port: u16 = line
        .trim()
        .strip_prefix("listening on https://127.0.0.1:")
        .unwrap_or_else(|| panic!("unexpected server banner {line:?}"))
        .parse()
        .unwrap();
    let ca = tls_dir.join("cert.pem");

    let (status, group) = get_with(cavs_fetch::tls_provider(), &ca, port);
    assert!(status.starts_with("HTTP/1.1 200"), "got {status:?}");
    assert_eq!(group, NamedGroup::X25519MLKEM768);

    // A client without post-quantum support is still served.
    let (status, group) = get_with(classical_only(), &ca, port);
    assert!(status.starts_with("HTTP/1.1 200"), "got {status:?}");
    assert_eq!(group, NamedGroup::X25519);
}

/// Serve one HTTPS request on an ephemeral port with `provider`, answering
/// an empty asset list; the thread yields the key exchange group negotiated.
fn serve_once(
    provider: Arc<CryptoProvider>,
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> (u16, JoinHandle<NamedGroup>) {
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        let conn = rustls::ServerConnection::new(Arc::new(config)).unwrap();
        let mut tls = rustls::StreamOwned::new(conn, tcp);
        let head = read_head(&mut tls);
        assert!(head.starts_with("GET /api/assets "), "got {head:?}");
        tls.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
              Content-Length: 2\r\nConnection: close\r\n\r\n[]",
        )
        .unwrap();
        tls.conn.send_close_notify();
        tls.flush().unwrap();
        tls.conn
            .negotiated_key_exchange_group()
            .expect("handshake finished without a key exchange group")
            .name()
    });
    (port, handle)
}

#[test]
fn cavs_client_negotiates_post_quantum_key_exchange() {
    let dir = tempfile::tempdir().unwrap();
    let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let ca = dir.path().join("cert.pem");
    std::fs::write(&ca, certified.cert.pem()).unwrap();
    let cert = certified.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        certified.signing_key.serialize_der(),
    ));

    let cases: [(Arc<CryptoProvider>, NamedGroup); 2] = [
        // A server built the way cavs-server is: aws-lc-rs defaults.
        (
            Arc::new(aws_lc_rs::default_provider()),
            NamedGroup::X25519MLKEM768,
        ),
        // A server without post-quantum support still gets a connection.
        (classical_only(), NamedGroup::X25519),
    ];
    for (provider, expected) in cases {
        let offered: Vec<NamedGroup> = provider.kx_groups.iter().map(|g| g.name()).collect();
        let (port, server) = serve_once(provider, cert.clone(), key.clone_key());
        let out = Command::new(bin("cavs-client"))
            .args([
                "list",
                &format!("https://127.0.0.1:{port}"),
                "--ca",
                ca.to_str().unwrap(),
            ])
            .output()
            .expect("failed to run cavs-client");
        assert!(
            out.status.success(),
            "cavs-client list against a server offering {offered:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            server.join().unwrap(),
            expected,
            "server offered {offered:?}"
        );
    }
}
