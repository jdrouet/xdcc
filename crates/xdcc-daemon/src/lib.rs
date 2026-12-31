pub mod announcement;
pub mod config;
pub mod index;
pub mod irc;
mod login;
pub mod network;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::{JoinError, JoinSet};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use crate::config::{Config, Network};
use crate::network::{stay_connected, stopped};

const SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);

/// Connects to every network until `stop` becomes true or loses its sender.
/// Fails if the task of a network panics.
pub async fn run(config: Config, mut stop: watch::Receiver<bool>) -> Result<(), JoinError> {
    let mut tasks = JoinSet::new();
    for network in config.networks {
        spawn(&mut tasks, network, stop.clone());
    }
    loop {
        tokio::select! {
            () = stopped(&mut stop) => break,
            Some(ended) = tasks.join_next() => ended?,
        }
    }
    let drain = async {
        while let Some(ended) = tasks.join_next().await {
            ended?;
        }
        Ok(())
    };
    // Dropping the set aborts the tasks still running.
    timeout(SHUTDOWN_LIMIT, drain).await.unwrap_or(Ok(()))
}

fn spawn(tasks: &mut JoinSet<()>, network: Network, stop: watch::Receiver<bool>) {
    let host = network.host.clone();
    let port = network.port;
    match network.tls.clone().map(Arc::new) {
        Some(roots) => {
            let connect = move || connect_tls(host.clone(), port, roots.clone());
            tasks.spawn(stay_connected(network, connect, stop));
        }
        None => {
            let connect = move || {
                let host = host.clone();
                async move { TcpStream::connect((host, port)).await }
            };
            tasks.spawn(stay_connected(network, connect, stop));
        }
    }
}

async fn connect_tls(
    host: String,
    port: u16,
    roots: Arc<RootCertStore>,
) -> io::Result<TlsStream<TcpStream>> {
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from(host.clone()).map_err(io::Error::other)?;
    let stream = TcpStream::connect((host, port)).await?;
    TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
}
