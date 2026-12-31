use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use tokio::task::JoinError;
use xdcc_daemon::config::Config;
use xdcc_daemon::index::Index;
use xdcc_daemon::search::Reader;
use xdcc_daemon::web::Server;

fn main() -> io::Result<ExitCode> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [arg] if arg == "--version" => {
            writeln!(
                io::stdout(),
                "{} {}",
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION")
            )?;
            Ok(ExitCode::SUCCESS)
        }
        [path] if !path.as_encoded_bytes().starts_with(b"-") => daemon(Path::new(path)),
        _ => {
            writeln!(io::stderr(), "usage: xdcc-daemon <config.toml> | --version")?;
            Ok(ExitCode::from(2))
        }
    }
}

fn daemon(path: &Path) -> io::Result<ExitCode> {
    let mut config = match Config::load(path) {
        Ok(config) => config,
        Err(error) => {
            writeln!(io::stderr(), "{error}")?;
            return Ok(ExitCode::FAILURE);
        }
    };
    let index = match Index::open(&config.database) {
        Ok(index) => index,
        Err(error) => {
            writeln!(io::stderr(), "{error}")?;
            return Ok(ExitCode::FAILURE);
        }
    };
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .init();
    let web = match config.web.take() {
        Some(web) => {
            let listen = web.listen;
            let reader = match Reader::open(&config.database) {
                Ok(reader) => reader,
                Err(error) => {
                    writeln!(io::stderr(), "{error}")?;
                    return Ok(ExitCode::FAILURE);
                }
            };
            match Server::bind(web, reader) {
                Ok(server) => Some(server),
                Err(error) => {
                    writeln!(io::stderr(), "cannot listen on {listen}: {error}")?;
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
        None => {
            tracing::info!("web UI off: no [web] table in the configuration");
            None
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    let ended = runtime.block_on(until_signal(config, index, web));
    // A name lookup still running must not delay the exit.
    runtime.shutdown_background();
    match ended? {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(error) => {
            writeln!(io::stderr(), "{error}")?;
            Ok(ExitCode::FAILURE)
        }
    }
}

async fn until_signal(
    config: Config,
    index: Index,
    web: Option<Server>,
) -> io::Result<Result<(), JoinError>> {
    // Installed before connecting, so that no signal is missed.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let (stop, stopped) = watch::channel(false);
    let run = xdcc_daemon::run(config, index, web, stopped);
    tokio::pin!(run);
    tokio::select! {
        ended = &mut run => return Ok(ended),
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    stop.send_replace(true);
    Ok(run.await)
}
