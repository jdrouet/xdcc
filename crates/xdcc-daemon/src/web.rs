//! The web UI and its HTTP API. Everything a client sends is hostile.

use std::borrow::Cow;
use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::digest::{Digest, SHA256, digest};
use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rusqlite::ErrorCode;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::{JoinError, JoinSet};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::announcement::PackNumber;
use crate::config;
use crate::network::stopped;
use crate::offer::{OfferError, safe_name};
use crate::request::{self, RequestError, Requester};
use crate::search::{Cursor, MAX_CHARS, MAX_WORDS, Query, QueryError, Reader};
use crate::transfer::Transfer;

const MAX_DOWNLOADS: usize = 8;
// So that downloads never take the connections of other requests.
const MAX_CONNECTIONS: usize = 64 + MAX_DOWNLOADS;
// Above the cursor of the longest file name.
const MAX_HEAD: usize = 64 * 1024;
const CONNECTION_LIMIT: Duration = Duration::from_secs(15);
// Above the time limits of the request, the resume and the connection to the bot.
const PREPARE_LIMIT: Duration = Duration::from_secs(150);
/// A silent bot or a stalled reader. Below the 180 s bots usually wait.
const IDLE_LIMIT: Duration = Duration::from_secs(120);
/// What a connection gets to end once stopped.
const STOP_LIMIT: Duration = Duration::from_secs(2);
const SEARCH_LIMIT: Duration = Duration::from_secs(5);
const ACCEPT_RETRY: Duration = Duration::from_secs(1);
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'; \
    require-trusted-types-for 'script'; trusted-types download";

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
        "/download.js" => (
            "text/javascript; charset=utf-8",
            include_str!("../web/download.js"),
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
    /// Who asks the bots of each network.
    bots: HashMap<String, Requester>,
    downloads: Arc<Semaphore>,
}

impl Server {
    /// Takes the port, without needing a runtime.
    pub fn bind(web: config::Web, reader: Reader) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind(web.listen)?;
        listener.set_nonblocking(true)?;
        let api = Api {
            token: digest(&SHA256, web.token.expose().as_bytes()),
            reader: Arc::new(Mutex::new(reader)),
            bots: HashMap::new(),
            downloads: Arc::new(Semaphore::new(MAX_DOWNLOADS)),
        };
        Ok(Self { listener, api })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Answers requests until `stop` becomes true or loses its sender. Packs are asked
    /// for through the requester of their network in `bots`.
    pub async fn serve(
        mut self,
        bots: HashMap<String, Requester>,
        mut stop: watch::Receiver<bool>,
    ) {
        self.api.bots = bots;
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
    let (deadline, moved) = watch::channel(Instant::now() + CONNECTION_LIMIT);
    let service = service_fn(move |request| {
        let api = api.clone();
        let deadline = deadline.clone();
        async move { Ok::<_, Infallible>(api.respond(&request, &deadline).await) }
    });
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .keep_alive(false)
        .max_buf_size(MAX_HEAD)
        .serve_connection(TokioIo::new(stream), service);
    let serve = async {
        tokio::pin!(connection);
        // What goes wrong here is the doing of the client, or logged by the download.
        tokio::select! {
            _ = connection.as_mut() => {}
            () = stopped(&mut stop) => {
                connection.as_mut().graceful_shutdown();
                let _ = timeout(STOP_LIMIT, connection).await;
            }
        }
    };
    tokio::select! {
        () = serve => {}
        () = expired(moved) => {}
    }
}

/// Returns once the deadline, which a download moves, has passed.
async fn expired(mut deadline: watch::Receiver<Instant>) {
    loop {
        let at = *deadline.borrow_and_update();
        tokio::select! {
            () = sleep_until(at) => if *deadline.borrow() <= Instant::now() {
                return;
            },
            Ok(()) = deadline.changed() => {}
        }
    }
}

/// The body of a response.
enum Content {
    Text(String),
    File(Box<Download>),
}

impl Body for Content {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        match self.get_mut() {
            Self::Text(text) => Pin::new(text)
                .poll_frame(cx)
                .map_err(|never| match never {}),
            Self::File(download) => {
                let frame = Pin::new(&mut download.transfer).poll_frame(cx);
                if let Poll::Ready(Some(Ok(_))) = &frame {
                    download.deadline.send_replace(Instant::now() + IDLE_LIMIT);
                }
                frame
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Text(text) => text.is_end_stream(),
            Self::File(download) => download.transfer.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Text(text) => text.size_hint(),
            Self::File(download) => download.transfer.size_hint(),
        }
    }
}

/// A file being relayed. Dropping it closes the connection to the bot.
struct Download {
    transfer: Transfer,
    _request: request::Request,
    _permit: OwnedSemaphorePermit,
    deadline: watch::Sender<Instant>,
    network: String,
    bot: String,
    number: PackNumber,
}

impl Drop for Download {
    fn drop(&mut self) {
        let (network, bot, number) = (&self.network, &self.bot, self.number.get());
        let size = self.transfer.size();
        if self.transfer.is_complete() {
            tracing::info!(%network, ?bot, number, size, "download complete");
        } else {
            let received = self.transfer.received();
            tracing::warn!(%network, ?bot, number, received, size, "download failed");
        }
    }
}

impl Api {
    async fn respond(
        &self,
        request: &Request<Incoming>,
        deadline: &watch::Sender<Instant>,
    ) -> Response<Content> {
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
        } else if file.is_none() && !matches!(path, "/api/token" | "/api/packs" | "/api/download") {
            empty(StatusCode::NOT_FOUND)
        } else if request.method() != Method::GET {
            let mut response = empty(StatusCode::METHOD_NOT_ALLOWED);
            let allowed = HeaderValue::from_static("GET");
            response.headers_mut().insert(header::ALLOW, allowed);
            response
        } else if let Some((kind, content)) = file {
            let mut response = Response::new(Content::Text(content.to_owned()));
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            response
        } else if path == "/api/token" {
            empty(StatusCode::NO_CONTENT)
        } else {
            let query = request.uri().query().unwrap_or_default();
            if path == "/api/packs" {
                self.packs(query).await
            } else {
                self.download(query, request.headers(), deadline).await
            }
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

    async fn packs(&self, parameters: &str) -> Response<Content> {
        let query = match Query::parse(&parameter(parameters, "q").unwrap_or_default()) {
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
        let Ok(after) = parameter(parameters, "after")
            .map(|after| Cursor::parse(&after))
            .transpose()
        else {
            return failure(StatusCode::BAD_REQUEST, "invalid_cursor", None);
        };
        self.search(query, after).await
    }

    async fn search(&self, query: Query, after: Option<Cursor>) -> Response<Content> {
        let search = move |reader: &mut Reader, waiting: Weak<()>| {
            let gone = move || waiting.strong_count() == 0;
            reader.search(&query, after.as_ref(), gone)
        };
        let page = match self.read(search).await {
            Ok(page) => page,
            Err(response) => return response,
        };
        match serde_json::to_string(&page) {
            Ok(body) => json(StatusCode::OK, body),
            Err(error) => {
                tracing::error!(%error, "cannot write a page of packs");
                internal()
            }
        }
    }

    /// Runs `work` on the index, one at a time and within the time limit.
    async fn read<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Reader, Weak<()>) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, Response<Content>> {
        let read = async {
            let mut reader = self.reader.clone().lock_owned().await;
            // Dropped with the request, which cancels a search.
            let request = Arc::new(());
            let waiting = Arc::downgrade(&request);
            tokio::task::spawn_blocking(move || {
                (waiting.strong_count() > 0).then(|| work(&mut reader, waiting))
            })
            .await
        };
        let unavailable = || failure(StatusCode::SERVICE_UNAVAILABLE, "unavailable", None);
        match timeout(SEARCH_LIMIT, read).await {
            Err(_) | Ok(Ok(None)) => Err(unavailable()),
            Ok(Ok(Some(Ok(value)))) => Ok(value),
            Ok(Ok(Some(Err(error)))) => match error.sqlite_error_code() {
                Some(
                    ErrorCode::DatabaseBusy
                    | ErrorCode::DatabaseLocked
                    | ErrorCode::OperationInterrupted,
                ) => Err(unavailable()),
                _ => {
                    tracing::error!(%error, "cannot read the index");
                    Err(internal())
                }
            },
            Ok(Err(error)) => {
                tracing::error!(%error, "reading the index failed");
                Err(internal())
            }
        }
    }

    async fn download(
        &self,
        parameters: &str,
        headers: &HeaderMap,
        deadline: &watch::Sender<Instant>,
    ) -> Response<Content> {
        let text = |name| parameter(parameters, name).filter(|value| !value.is_empty());
        let number = text("number")
            .and_then(|number| number.parse().ok())
            .and_then(PackNumber::new);
        let (Some(network), Some(bot), Some(number)) = (text("network"), text("bot"), number)
        else {
            return failure(StatusCode::BAD_REQUEST, "invalid_pack", None);
        };
        let (network, bot) = (network.into_owned(), bot.into_owned());
        let (expected, position) = match resumption(parameters, headers) {
            Ok(resumption) => resumption,
            Err(response) => return response,
        };
        let Ok(permit) = self.downloads.clone().try_acquire_owned() else {
            let status = StatusCode::SERVICE_UNAVAILABLE;
            return failure(status, "too_many_downloads", Some(MAX_DOWNLOADS));
        };
        let pack = {
            let (network, bot) = (network.clone(), bot.clone());
            move |reader: &mut Reader, _| reader.pack(&network, &bot, number)
        };
        match self.read(pack).await {
            Ok(Some(_)) => {}
            Ok(None) => return failure(StatusCode::NOT_FOUND, "unknown_pack", None),
            Err(response) => return response,
        }
        let Some(requester) = self.bots.get(&network) else {
            return refused(&RequestError::NetworkDown);
        };
        deadline.send_replace(Instant::now() + PREPARE_LIMIT);
        let fetched = fetch(requester, &bot, number, expected.as_ref(), position).await;
        let (name, transfer, request) = match fetched {
            Ok(fetched) => fetched,
            Err(response) => {
                // An error gets no more time than any other answer.
                deadline.send_replace(Instant::now() + CONNECTION_LIMIT);
                return response;
            }
        };
        deadline.send_replace(Instant::now() + IDLE_LIMIT);
        let size = transfer.size();
        let download = Download {
            transfer,
            _request: request,
            _permit: permit,
            deadline: deadline.clone(),
            network,
            bot,
            number,
        };
        let mut response = Response::new(Content::File(Box::new(download)));
        let headers = response.headers_mut();
        let kind = HeaderValue::from_static("application/octet-stream");
        headers.insert(header::CONTENT_TYPE, kind);
        headers.insert(header::CONTENT_DISPOSITION, attachment(&name));
        if position > 0 {
            let range = format!("bytes {position}-{}/{size}", size - 1);
            content_range(&mut response, &range);
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        }
        response
    }
}

/// The name and size of a file, as the first answer for it gave them.
type Expected = (String, u64);

/// The file a client expects, and where it wants it from.
fn resumption(
    parameters: &str,
    headers: &HeaderMap,
) -> Result<(Option<Expected>, u64), Response<Content>> {
    let invalid = || failure(StatusCode::BAD_REQUEST, "invalid_pack", None);
    let (name, size) = match (parameter(parameters, "name"), parameter(parameters, "size")) {
        (None, None) => return Ok((None, 0)),
        (Some(name), Some(size)) if !name.is_empty() => (name, size),
        _ => return Err(invalid()),
    };
    let size = digits(&size).filter(|&size| size > 0).ok_or_else(invalid)?;
    let position = range_start(headers).unwrap_or(0);
    if position > size {
        return Err(invalid());
    }
    if position == size {
        let status = StatusCode::RANGE_NOT_SATISFIABLE;
        let mut response = failure(status, "invalid_range", None);
        content_range(&mut response, &format!("bytes */{size}"));
        return Err(response);
    }
    Ok((Some((name.into_owned(), size)), position))
}

/// The `N` of a lone `bytes=N-`. HTTP allows ignoring any other range.
fn range_start(headers: &HeaderMap) -> Option<u64> {
    let mut values = headers.get_all(header::RANGE).iter();
    let (value, None) = (values.next()?, values.next()) else {
        return None;
    };
    digits(
        value
            .to_str()
            .ok()?
            .strip_prefix("bytes=")?
            .strip_suffix('-')?,
    )
}

// `parse` alone accepts a sign.
fn digits(text: &str) -> Option<u64> {
    let digits = text.bytes().all(|byte| byte.is_ascii_digit());
    digits.then(|| text.parse().ok()).flatten()
}

fn content_range(response: &mut Response<Content>, range: &str) {
    // Made of digits: it is always a valid value.
    if let Ok(range) = HeaderValue::from_str(range) {
        response.headers_mut().insert(header::CONTENT_RANGE, range);
    }
}

/// Asks the bot for the pack and connects to it. Returns the name to serve it under.
async fn fetch(
    requester: &Requester,
    bot: &str,
    number: PackNumber,
    expected: Option<&Expected>,
    position: u64,
) -> Result<(String, Transfer, request::Request), Response<Content>> {
    let (offer, mut request) = requester
        .ask(bot, number)
        .await
        .map_err(|error| refused(&error))?;
    let name = safe_name(&offer.file_name).unwrap_or_else(|| format!("pack-{}", number.get()));
    if expected.is_some_and(|(expected, size)| *expected != name || *size != offer.size) {
        return Err(failure(StatusCode::CONFLICT, "other_file", None));
    }
    if position > 0 {
        let resumed = requester.resume(&request, &offer, position).await;
        resumed.map_err(|error| refused(&error))?;
    }
    let transfer = Transfer::connect(&offer, position).await.map_err(|error| {
        tracing::warn!(?bot, number = number.get(), %error, "cannot connect to the bot");
        failure(StatusCode::BAD_GATEWAY, "transfer_failed", None)
    })?;
    request.connected();
    Ok((name, transfer, request))
}

fn parameter<'a>(parameters: &'a str, wanted: &str) -> Option<Cow<'a, str>> {
    form_urlencoded::parse(parameters.as_bytes())
        .find(|(name, _)| name == wanted)
        .map(|(_, value)| value)
}

/// The response for a request a bot did not answer with an offer.
fn refused(error: &RequestError) -> Response<Content> {
    use RequestError as E;
    let (status, code, message) = match error {
        E::NetworkDown => (StatusCode::SERVICE_UNAVAILABLE, "network_down", None),
        E::BotBusy => (StatusCode::CONFLICT, "bot_busy", None),
        E::BotOffline => (StatusCode::BAD_GATEWAY, "bot_offline", None),
        E::NoSuchPack => (StatusCode::BAD_GATEWAY, "no_such_pack", None),
        E::Queued(text) => (StatusCode::BAD_GATEWAY, "bot_queued", Some(text)),
        E::Refused(text) => (StatusCode::BAD_GATEWAY, "bot_refused", Some(text)),
        E::Silent(text) => (StatusCode::GATEWAY_TIMEOUT, "bot_silent", text.as_ref()),
        E::NotResumed(text) => (StatusCode::BAD_GATEWAY, "not_resumed", text.as_ref()),
        E::Offer(OfferError::Address) => (StatusCode::BAD_GATEWAY, "address_refused", None),
        E::Offer(_) => (StatusCode::BAD_GATEWAY, "offer_refused", None),
    };
    match message.map(serde_json::to_string) {
        Some(Ok(message)) => json(
            status,
            format!("{{\"error\":\"{code}\",\"message\":{message}}}"),
        ),
        _ => failure(status, code, None),
    }
}

/// `name` is a safe base name: both forms of the header keep it a single value.
fn attachment(name: &str) -> HeaderValue {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c == ' ' || c.is_ascii_graphic() {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut value = format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            value.push(char::from(byte));
        } else {
            let _ = write!(value, "%{byte:02X}");
        }
    }
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

fn internal() -> Response<Content> {
    failure(StatusCode::INTERNAL_SERVER_ERROR, "internal", None)
}

fn empty(status: StatusCode) -> Response<Content> {
    let mut response = Response::new(Content::Text(String::new()));
    *response.status_mut() = status;
    response
}

fn json(status: StatusCode, body: String) -> Response<Content> {
    let mut response = Response::new(Content::Text(body));
    *response.status_mut() = status;
    let kind = HeaderValue::from_static("application/json");
    response.headers_mut().insert(header::CONTENT_TYPE, kind);
    response
}

fn failure(status: StatusCode, code: &str, max: Option<usize>) -> Response<Content> {
    let max = max.map_or_else(String::new, |max| format!(",\"max\":{max}"));
    json(status, format!("{{\"error\":\"{code}\"{max}}}"))
}
