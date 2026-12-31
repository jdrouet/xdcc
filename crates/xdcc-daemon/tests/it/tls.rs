use std::fs;
use std::io;
use std::sync::Arc;

use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinError, JoinHandle};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tokio_rustls::server::TlsStream;
use xdcc_daemon::config::Config;
use xdcc_daemon::index::Index;
use xdcc_daemon::run;

use crate::fake_server::{FakeServer, REAL_LIMIT, accept};
use crate::temp_dir;

struct Daemon {
    stop: watch::Sender<bool>,
    task: JoinHandle<Result<(), JoinError>>,
}

/// Runs the daemon against a TLS server whose certificate is for `name`.
/// The daemon trusts the authority that signed it only if `trusted`.
async fn start(
    test: &str,
    name: &str,
    trusted: bool,
) -> (Daemon, io::Result<TlsStream<TcpStream>>) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_pem = ca.self_signed(&ca_key).unwrap().pem();
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(vec![name.to_owned()])
        .unwrap()
        .signed_by(&key, &Issuer::new(ca, ca_key))
        .unwrap();
    let server = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.der().clone()],
            PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();

    let dir = temp_dir("tls", test);
    let ca_file = dir.join("ca.pem");
    fs::write(&ca_file, ca_pem).unwrap();
    let trust = match trusted {
        true => format!("ca_file = {ca_file:?}"),
        false => String::new(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = dir.join("xdcc.toml");
    fs::write(
        &config,
        format!(
            "[networks.alpha]\nhost = \"127.0.0.1\"\nport = {port}\nnickname = \"finder\"\n\
             {trust}\n[[networks.alpha.channels]]\nname = \"#made-up\"\n"
        ),
    )
    .unwrap();

    let (stop, stopped) = watch::channel(false);
    let index = Index::open(&dir.join("xdcc.db")).unwrap();
    let task = tokio::spawn(run(Config::load(&config).unwrap(), index, None, stopped));
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let handshake = timeout(REAL_LIMIT, acceptor.accept(accept(&listener).await));
    let handshake = handshake.await.expect("no handshake");
    (Daemon { stop, task }, handshake)
}

async fn stop(daemon: Daemon) {
    daemon.stop.send(true).unwrap();
    let ended = timeout(REAL_LIMIT, daemon.task).await;
    ended.expect("run did not return").unwrap().unwrap();
}

#[tokio::test]
async fn connects_with_a_trusted_certificate() {
    let (daemon, stream) = start("trusted", "127.0.0.1", true).await;
    let mut server = FakeServer::real_time(stream.unwrap());

    server.expect("NICK finder").await;
    server.expect("USER finder 0 * finder").await;
    server.welcome("finder").await;
    server.expect("JOIN #made-up").await;
    daemon.stop.send(true).unwrap();
    server.expect("QUIT").await;
    drop(server);
    stop(daemon).await;
}

// A failed handshake carries no application data.
#[tokio::test]
async fn refuses_an_unknown_authority() {
    let (daemon, handshake) = start("unknown", "127.0.0.1", false).await;

    let error = handshake.unwrap_err().to_string();
    assert!(error.contains("UnknownCA"), "{error}");
    stop(daemon).await;
}

#[tokio::test]
async fn refuses_a_certificate_for_another_host() {
    let (daemon, handshake) = start("other-host", "other.example", true).await;

    let error = handshake.unwrap_err().to_string();
    assert!(error.contains("BadCertificate"), "{error}");
    stop(daemon).await;
}
