pub mod announcement;
pub mod config;
pub mod index;
pub mod irc;
mod login;
pub mod network;
pub mod offer;
pub mod request;
pub mod search;
pub mod transfer;
pub mod web;

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinSet};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use crate::config::{Config, Network};
use crate::index::{Index, Pack};
use crate::network::{stay_connected, stopped};
use crate::request::Inbox;

const SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);
const STORE_LIMIT: Duration = Duration::from_secs(2);
const PACK_QUEUE: usize = 1024;

/// Connects to every network, indexes the announced packs and serves the web UI until `stop`
/// becomes true or loses its sender. Fails if a task panics.
pub async fn run(
    config: Config,
    index: Index,
    web: Option<web::Server>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), JoinError> {
    let (packs, queue) = mpsc::channel(PACK_QUEUE);
    // Not in the set: it must outlive the networks to store what they queued.
    let mut writer = tokio::task::spawn_blocking(move || store(&index, queue));
    let mut tasks = JoinSet::new();
    let mut bots = HashMap::new();
    for network in config.networks {
        let (requester, requests) = request::channel();
        bots.insert(network.name.clone(), requester);
        spawn(&mut tasks, network, packs.clone(), requests, stop.clone());
    }
    if let Some(web) = web {
        tasks.spawn(web.serve(bots, stop.clone()));
    }
    let mut writing = true;
    let mut ended = loop {
        tokio::select! {
            () = stopped(&mut stop) => break Ok(()),
            Some(task) = tasks.join_next() => if task.is_err() {
                break task;
            },
            written = &mut writer => {
                writing = false;
                break written;
            }
        }
    };
    if ended.is_ok() {
        let drain = async {
            while let Some(task) = tasks.join_next().await {
                task?;
            }
            Ok(())
        };
        ended = timeout(SHUTDOWN_LIMIT, drain).await.unwrap_or(Ok(()));
    }
    tasks.abort_all();
    while let Some(task) = tasks.join_next().await {
        if let Err(error) = task
            && error.is_panic()
        {
            ended = ended.and(Err(error));
        }
    }
    // The writer ends once the queue has no sender left.
    drop(packs);
    if writing {
        match timeout(STORE_LIMIT, writer).await {
            Ok(written) => ended = ended.and(written),
            Err(_) => tracing::error!("packs still queued may be lost"),
        }
    }
    ended
}

fn store(index: &Index, mut queue: mpsc::Receiver<Pack>) {
    while let Some(pack) = queue.blocking_recv() {
        if let Err(error) = index.record(&pack) {
            not_stored(&pack, &error.to_string());
        }
    }
}

fn not_stored(pack: &Pack, reason: &str) {
    tracing::error!(
        network = %pack.network,
        bot = ?pack.bot,
        number = pack.announcement.number.get(),
        %reason,
        "pack not stored"
    );
}

fn spawn(
    tasks: &mut JoinSet<()>,
    network: Network,
    packs: mpsc::Sender<Pack>,
    requests: Inbox,
    stop: watch::Receiver<bool>,
) {
    let host = network.host.clone();
    let port = network.port;
    match network.tls.clone().map(Arc::new) {
        Some(roots) => {
            let connect = move || connect_tls(host.clone(), port, roots.clone());
            tasks.spawn(stay_connected(network, packs, requests, connect, stop));
        }
        None => {
            let connect = move || {
                let host = host.clone();
                async move { TcpStream::connect((host, port)).await }
            };
            tasks.spawn(stay_connected(network, packs, requests, connect, stop));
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
