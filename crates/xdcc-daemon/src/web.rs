//! The web UI and its HTTP API. Everything a client sends is hostile.

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::digest::{Digest, SHA256, digest};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rusqlite::ErrorCode;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Semaphore, watch};
use tokio::task::{JoinError, JoinSet};
use tokio::time::{sleep, timeout};

use crate::config;
use crate::network::stopped;
use crate::search::{Cursor, MAX_CHARS, MAX_WORDS, Query, QueryError, Reader};

const MAX_CONNECTIONS: usize = 64;
// Above the cursor of the longest file name.
const MAX_HEAD: usize = 64 * 1024;
const CONNECTION_LIMIT: Duration = Duration::from_secs(15);
const SEARCH_LIMIT: Duration = Duration::from_secs(5);
const ACCEPT_RETRY: Duration = Duration::from_secs(1);
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'; \
    require-trusted-types-for 'script'";

/// The files of the page, served without a token.
fn file(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match path {
        "/" => (
            "text/html; charset=utf-8",
            include_str!("../web/index.html"),
        ),
        "/page.css" => ("text/css; charset=utf-8", include_str!("../web/page.css")),
        "/page.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../web/page.js"),
        ),
        _ => return None,
    })
}

pub struct Server {
    listener: std::net::TcpListener,
    api: Api,
}

struct Api {
    token: Digest,
    /// One search at a time.
    reader: Arc<Mutex<Reader>>,
}

impl Server {
    /// Takes the port, without needing a runtime.
    pub fn bind(web: config::Web, reader: Reader) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind(web.listen)?;
        listener.set_nonblocking(true)?;
        let api = Api {
            token: digest(&SHA256, web.token.expose().as_bytes()),
            reader: Arc::new(Mutex::new(reader)),
        };
        Ok(Self { listener, api })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Answers requests until `stop` becomes true or loses its sender.
    pub async fn serve(self, mut stop: watch::Receiver<bool>) {
        let listening = TcpListener::from_std(self.listener)
            .and_then(|listener| Ok((listener.local_addr()?, listener)));
        let (address, listener) = match listening {
            Ok(listening) => listening,
            Err(error) => {
                tracing::error!(%error, "web UI not served");
                return;
            }
        };
        tracing::info!("web UI on http://{address}");
        let api = Arc::new(self.api);
        let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut connections = JoinSet::new();
        loop {
            let accept = async {
                let permit = permits.clone().acquire_owned().await;
                (permit, listener.accept().await)
            };
            tokio::select! {
                () = stopped(&mut stop) => break,
                Some(ended) = connections.join_next() => reap(ended),
                (permit, accepted) = accept => match accepted {
                    Ok((stream, _)) => {
                        let connection = connection(api.clone(), stream, stop.clone());
                        connections.spawn(async move {
                            connection.await;
                            drop(permit);
                        });
                    }
                    Err(error) => {
                        tracing::error!(%error, "cannot accept a web connection");
                        tokio::select! {
                            () = stopped(&mut stop) => break,
                            () = sleep(ACCEPT_RETRY) => {}
                        }
                    }
                },
            }
        }
        drop(listener);
        while let Some(ended) = connections.join_next().await {
            reap(ended);
        }
    }
}

fn reap(ended: Result<(), JoinError>) {
    if let Err(error) = ended
        && error.is_panic()
    {
        tracing::error!(%error, "web connection failed");
    }
}

/// Serves one request, then closes.
async fn connection(api: Arc<Api>, stream: TcpStream, mut stop: watch::Receiver<bool>) {
    let service = service_fn(move |request| {
        let api = api.clone();
        async move { Ok::<_, Infallible>(api.respond(&request).await) }
    });
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .keep_alive(false)
        .max_buf_size(MAX_HEAD)
        .serve_connection(TokioIo::new(stream), service);
    let serve = async {
        tokio::pin!(connection);
        // What goes wrong here is the doing of the client.
        tokio::select! {
            _ = connection.as_mut() => {}
            () = stopped(&mut stop) => {
                connection.as_mut().graceful_shutdown();
                let _ = connection.await;
            }
        }
    };
    let _ = timeout(CONNECTION_LIMIT, serve).await;
}

impl Api {
    async fn respond(&self, request: &Request<Incoming>) -> Response<String> {
        let path = request.uri().path();
        let api = path.starts_with("/api/");
        let file = file(path);
        let mut response = if api && !self.authorized(request) {
            let mut response = failure(StatusCode::UNAUTHORIZED, "invalid_token", None);
            let scheme = HeaderValue::from_static("Bearer");
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, scheme);
            response
        } else if file.is_none() && !matches!(path, "/api/token" | "/api/packs") {
            empty(StatusCode::NOT_FOUND)
        } else if request.method() != Method::GET {
            let mut response = empty(StatusCode::METHOD_NOT_ALLOWED);
            let allowed = HeaderValue::from_static("GET");
            response.headers_mut().insert(header::ALLOW, allowed);
            response
        } else if let Some((kind, content)) = file {
            let mut response = Response::new(content.to_owned());
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            response
        } else if path == "/api/token" {
            empty(StatusCode::NO_CONTENT)
        } else {
            self.packs(request.uri().query().unwrap_or_default()).await
        };
        let headers = response.headers_mut();
        for (name, value) in [
            (header::CONTENT_SECURITY_POLICY, POLICY),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        if api {
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        }
        response
    }

    fn authorized(&self, request: &Request<Incoming>) -> bool {
        request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.as_bytes().strip_prefix(b"Bearer "))
            // Digests have one length, so the comparison tells nothing about the token.
            .is_some_and(|token| {
                let given = digest(&SHA256, token);
                verify_slices_are_equal(given.as_ref(), self.token.as_ref()).is_ok()
            })
    }

    async fn packs(&self, parameters: &str) -> Response<String> {
        let parameter = |wanted: &str| {
            form_urlencoded::parse(parameters.as_bytes())
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| value)
        };
        let query = match Query::parse(&parameter("q").unwrap_or_default()) {
            Ok(query) => query,
            Err(error) => {
                let (code, max) = match error {
                    QueryError::TooLong => ("query_too_long", Some(MAX_CHARS)),
                    QueryError::NoWords => ("no_words", None),
                    QueryError::TooManyWords => ("too_many_words", Some(MAX_WORDS)),
                };
                return failure(StatusCode::BAD_REQUEST, code, max);
            }
        };
        let Ok(after) = parameter("after")
            .map(|after| Cursor::parse(&after))
            .transpose()
        else {
            return failure(StatusCode::BAD_REQUEST, "invalid_cursor", None);
        };
        self.search(query, after).await
    }

    async fn search(&self, query: Query, after: Option<Cursor>) -> Response<String> {
        let search = async {
            let mut reader = self.reader.clone().lock_owned().await;
            // Dropped with the request, which cancels the search.
            let request = Arc::new(());
            let waiting = Arc::downgrade(&request);
            let gone = move || waiting.strong_count() == 0;
            tokio::task::spawn_blocking(move || {
                (!gone()).then(|| reader.search(&query, after.as_ref(), gone))
            })
            .await
        };
        let unavailable = || failure(StatusCode::SERVICE_UNAVAILABLE, "unavailable", None);
        let internal = || failure(StatusCode::INTERNAL_SERVER_ERROR, "internal", None);
        match timeout(SEARCH_LIMIT, search).await {
            Err(_) | Ok(Ok(None)) => unavailable(),
            Ok(Ok(Some(Ok(page)))) => match serde_json::to_string(&page) {
                Ok(body) => json(StatusCode::OK, body),
                Err(error) => {
                    tracing::error!(%error, "cannot write a page of packs");
                    internal()
                }
            },
            Ok(Ok(Some(Err(error)))) => match error.sqlite_error_code() {
                Some(
                    ErrorCode::DatabaseBusy
                    | ErrorCode::DatabaseLocked
                    | ErrorCode::OperationInterrupted,
                ) => unavailable(),
                _ => {
                    tracing::error!(%error, "cannot search the index");
                    internal()
                }
            },
            Ok(Err(error)) => {
                tracing::error!(%error, "search failed");
                internal()
            }
        }
    }
}

fn empty(status: StatusCode) -> Response<String> {
    let mut response = Response::new(String::new());
    *response.status_mut() = status;
    response
}

fn json(status: StatusCode, body: String) -> Response<String> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let kind = HeaderValue::from_static("application/json");
    response.headers_mut().insert(header::CONTENT_TYPE, kind);
    response
}

fn failure(status: StatusCode, code: &str, max: Option<usize>) -> Response<String> {
    let max = max.map_or_else(String::new, |max| format!(",\"max\":{max}"));
    json(status, format!("{{\"error\":\"{code}\"{max}}}"))
}
