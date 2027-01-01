use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::Connection;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use xdcc_daemon::announcement::Announcement;
use xdcc_daemon::config::Config;
use xdcc_daemon::index::{Index, Pack};
use xdcc_daemon::search::Reader;
use xdcc_daemon::web::Server;

use crate::fake_server::REAL_LIMIT;

pub const TOKEN: &str = "made-up-token-16";

struct Web {
    address: SocketAddr,
    database: PathBuf,
    index: Index,
    stop: watch::Sender<bool>,
    served: JoinHandle<()>,
}

fn serve(test: &str) -> Web {
    let dir = crate::temp_dir("web", test);
    for name in ["packs.db", "packs.db-wal", "packs.db-shm"] {
        let _ = fs::remove_file(dir.join(name));
    }
    let database = dir.join("packs.db");
    let index = Index::open(&database).unwrap();
    fs::write(dir.join("token"), TOKEN).unwrap();
    let config = format!(
        "[web]\nlisten = \"127.0.0.1:0\"\ntoken_file = {:?}\n\
         [networks.made-up]\nhost = \"127.0.0.1\"\nnickname = \"finder\"\n\
         [[networks.made-up.channels]]\nname = \"#made-up\"\n",
        dir.join("token")
    );
    fs::write(dir.join("xdcc.toml"), config).unwrap();
    let web = Config::load(&dir.join("xdcc.toml")).unwrap().web.unwrap();
    let server = Server::bind(web, Reader::open(&database).unwrap()).unwrap();
    let address = server.local_addr().unwrap();
    let (stop, stopped) = watch::channel(false);
    Web {
        address,
        database,
        index,
        stop,
        served: tokio::spawn(server.serve(HashMap::new(), stopped)),
    }
}

fn record(web: &Web, number: u32, file_name: &str) {
    let pack = Pack {
        network: "made-up".to_owned(),
        bot: "PackBot".to_owned(),
        bot_key: "packbot".to_owned(),
        announcement: Announcement::parse(&format!("#{number} 1x [1K] {file_name}")).unwrap(),
        last_seen: UNIX_EPOCH + Duration::from_secs(100),
    };
    web.index.record(&pack).unwrap();
}

/// Sends the bytes and reads until the daemon closes.
pub async fn send(address: SocketAddr, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

pub struct Answer {
    pub status: u16,
    /// The header lines, with lowercase names.
    pub head: String,
    pub body: String,
}

/// Also checks the headers every response of the daemon must have.
pub fn answer(path: &str, response: &str) -> Answer {
    let (head, body) = response.split_once("\r\n\r\n").expect(response);
    for header in [
        "content-security-policy: default-src 'none'; script-src 'self'; style-src 'self'; \
         connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'; \
         require-trusted-types-for 'script'; trusted-types download",
        "referrer-policy: no-referrer",
        "x-content-type-options: nosniff",
    ] {
        assert!(head.contains(header), "{head}");
    }
    let stored = head.contains("cache-control: no-store");
    assert_eq!(stored, path.starts_with("/api/"), "{path}: {head}");
    assert!(!head.contains("access-control"), "{head}");
    Answer {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

pub fn request(method: &str, path: &str, authorization: Option<&str>) -> String {
    let authorization =
        authorization.map_or_else(String::new, |value| format!("Authorization: {value}\r\n"));
    format!("{method} {path} HTTP/1.1\r\nHost: made-up.example\r\n{authorization}\r\n")
}

pub async fn get(address: SocketAddr, path: &str) -> Answer {
    let bearer = format!("Bearer {TOKEN}");
    let request = request("GET", path, Some(&bearer));
    let response = timeout(REAL_LIMIT, send(address, request.as_bytes())).await;
    answer(path, &response.expect("no answer"))
}

async fn call(web: &Web, method: &str, path: &str, authorization: Option<&str>) -> Answer {
    let request = request(method, path, authorization);
    let response = timeout(REAL_LIMIT, send(web.address, request.as_bytes())).await;
    answer(path, &response.expect("no answer"))
}

fn assert_answer(answer: &Answer, status: u16, body: &str) {
    assert_eq!((answer.status, answer.body.as_str()), (status, body));
}

#[tokio::test]
async fn refuses_every_api_path_without_the_token() {
    let web = serve("refused");
    let longer = format!("Bearer {TOKEN}x");
    let basic = format!("Basic {TOKEN}");
    let shorter = format!("Bearer {}", &TOKEN[1..]);
    let wrong = [
        None,
        Some("Bearer made-up-token-17"),
        Some("Bearer "),
        Some(shorter.as_str()),
        Some(longer.as_str()),
        Some(basic.as_str()),
        Some(TOKEN),
    ];

    for authorization in wrong {
        for (method, path) in [
            ("GET", "/api/token"),
            ("GET", "/api/packs?q=a"),
            ("GET", "/api/packs?after=!"),
            ("GET", "/api/nothing"),
            ("GET", "/api/"),
            ("POST", "/api/token"),
        ] {
            let answer = call(&web, method, path, authorization).await;

            assert_answer(&answer, 401, r#"{"error":"invalid_token"}"#);
            assert!(answer.head.contains("www-authenticate: Bearer"));
        }
    }
}

#[tokio::test]
async fn accepts_the_token() {
    let web = serve("accepted");

    assert_answer(&get(web.address, "/api/token").await, 204, "");
}

#[tokio::test]
async fn serves_the_page_without_a_token() {
    let web = serve("page");

    for (path, kind, start) in [
        ("/", "text/html", "<!doctype html>"),
        ("/page.css", "text/css", ":root {"),
        ("/page.js", "text/javascript", "\"use strict\";"),
        ("/download.js", "text/javascript", "\"use strict\";"),
    ] {
        let answer = call(&web, "GET", path, None).await;

        assert_eq!(answer.status, 200, "{path}");
        assert!(answer.body.starts_with(start), "{path}");
        let kind = format!("content-type: {kind}; charset=utf-8");
        assert!(answer.head.contains(&kind), "{}", answer.head);
        assert!(answer.head.contains("cache-control: no-cache"), "{path}");
    }
}

/// The policy would block the first ones, and names must stay text.
#[tokio::test]
async fn keeps_the_page_free_of_inline_code_and_markup_injection() {
    let web = serve("inline");

    let html = call(&web, "GET", "/", None).await.body;
    assert_eq!(html.matches("<script").count(), 1);
    assert!(html.contains("<script src=\"page.js\" defer></script>"));
    for inline in ["<style", "style=", " onclick=", " onsubmit=", " onload="] {
        assert!(!html.contains(inline), "{inline}");
    }
    for path in ["/page.js", "/download.js"] {
        let script = call(&web, "GET", path, None).await.body;
        for sink in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
        ] {
            assert!(!script.contains(sink), "{path}: {sink}");
        }
    }
}

#[tokio::test]
async fn gives_the_packs_page_by_page() {
    let web = serve("pages");
    record(&web, 1, "Made-up.File.tar");
    for number in 2..=52 {
        record(&web, number, &format!("other.{number:03}.mkv"));
    }

    let found = get(web.address, "/api/packs?q=up+made%20fil").await;
    assert_answer(
        &found,
        200,
        r#"{"packs":[{"network":"made-up","bot":"PackBot","number":1,"file_name":"Made-up.File.tar","approximate_size":1024,"last_seen":100}],"next":null}"#,
    );
    assert!(found.head.contains("content-type: application/json"));

    let first = get(web.address, "/api/packs?q=other").await;
    assert_eq!(first.status, 200);
    assert_eq!(first.body.matches("\"number\":").count(), 50);
    let (_, next) = first.body.split_once("\"next\":\"").unwrap();
    let next = next.strip_suffix("\"}").unwrap();

    let second = get(web.address, &format!("/api/packs?q=other&after={next}")).await;
    assert_eq!(second.body.matches("\"number\":").count(), 1);
    assert!(second.body.contains("\"number\":52,"), "{}", second.body);
    assert!(second.body.ends_with("\"next\":null}"), "{}", second.body);
}

#[tokio::test]
async fn names_what_is_wrong_with_a_search() {
    let web = serve("mistakes");
    let long = format!("/api/packs?q={}", "a".repeat(201));
    let many = format!("/api/packs?q={}", "a+".repeat(21));
    let no_words = r#"{"error":"no_words"}"#;
    let cursor = r#"{"error":"invalid_cursor"}"#;

    for (path, body) in [
        ("/api/packs", no_words),
        ("/api/packs?q=", no_words),
        ("/api/packs?q=+.-", no_words),
        (long.as_str(), r#"{"error":"query_too_long","max":200}"#),
        (many.as_str(), r#"{"error":"too_many_words","max":20}"#),
        ("/api/packs?q=a&after=", cursor),
        ("/api/packs?q=a&after=%00%ff", cursor),
    ] {
        assert_answer(&get(web.address, path).await, 400, body);
    }
}

#[tokio::test]
async fn refuses_other_routes_and_methods() {
    let web = serve("routes");
    let bearer = format!("Bearer {TOKEN}");

    for path in [
        "/api",
        "/nothing",
        "/index.html",
        "/api/nothing",
        "/api/token/",
    ] {
        assert_answer(&call(&web, "GET", path, Some(&bearer)).await, 404, "");
    }
    for method in ["POST", "HEAD", "OPTIONS", "DELETE"] {
        for path in ["/", "/page.js", "/api/token", "/api/packs?q=a"] {
            let answer = call(&web, method, path, Some(&bearer)).await;

            assert_answer(&answer, 405, "");
            assert!(answer.head.contains("allow: GET"), "{}", answer.head);
        }
    }
}

#[tokio::test]
async fn refuses_a_head_of_64_kib() {
    let web = serve("head");
    let mut request = b"GET /api/token HTTP/1.1\r\nX-Filler: ".to_vec();
    request.resize(64 * 1024, b'a');

    let response = timeout(REAL_LIMIT, send(web.address, &request)).await;

    let response = response.expect("no answer");
    assert!(response.starts_with("HTTP/1.1 431 "), "{response}");
}

#[tokio::test]
async fn takes_the_cursor_of_the_longest_name_in_small_pieces() {
    let web = serve("long-cursor");
    for number in 1..=49 {
        record(&web, number, &format!("word.{number:02}"));
    }
    // An IRC line is at most 8704 bytes, and each invalid one becomes U+FFFD.
    record(&web, 50, &format!("word.{}", "\u{fffd}".repeat(8650)));
    record(&web, 51, "zz.word");
    let first = get(web.address, "/api/packs?q=word").await;
    let (_, next) = first.body.split_once("\"next\":\"").unwrap();
    let path = format!("/api/packs?q=word&after={}", next.trim_end_matches("\"}"));
    let request = request("GET", &path, Some(&format!("Bearer {TOKEN}")));

    let exchange = async {
        let mut stream = TcpStream::connect(web.address).await.unwrap();
        for piece in request.as_bytes().chunks(1024) {
            stream.write_all(piece).await.unwrap();
            // Lets the daemon read the piece.
            tokio::task::yield_now().await;
        }
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    };
    let response = timeout(REAL_LIMIT, exchange).await.expect("no answer");

    let answer = answer(&path, &response);
    assert_eq!(answer.status, 200);
    assert!(answer.body.contains("\"number\":51,"), "{}", answer.body);
}

#[tokio::test]
async fn reports_an_index_it_cannot_read() {
    let web = serve("broken");
    Connection::open(&web.database)
        .unwrap()
        .execute_batch("DROP TABLE packs")
        .unwrap();

    let answer = get(web.address, "/api/packs?q=a").await;

    assert_answer(&answer, 500, r#"{"error":"internal"}"#);
}

#[tokio::test(start_paused = true)]
async fn closes_a_connection_that_sends_half_a_request() {
    let web = serve("slow");
    let start = Instant::now();

    let response = send(web.address, b"GET /api/token HTTP/1.1\r\nHost:").await;

    assert_eq!(response, "");
    assert!(start.elapsed() >= Duration::from_secs(15));
}

/// Moves the paused clock until the request is answered.
async fn get_while_waiting(web: &Web, path: &str) -> Answer {
    let bearer = format!("Bearer {TOKEN}");
    let request = request("GET", path, Some(&bearer));
    let clock = async {
        loop {
            tokio::time::advance(Duration::from_millis(10)).await;
        }
    };
    let response = tokio::select! {
        response = send(web.address, request.as_bytes()) => response,
        () = clock => unreachable!("the clock never ends"),
    };
    answer(path, &response)
}

#[tokio::test(start_paused = true)]
async fn gives_up_on_a_search_that_does_not_end() {
    let web = serve("endless");
    record(&web, 1, "word.mkv");
    let database = Connection::open(&web.database).unwrap();
    database
        .execute_batch(
            "DROP TABLE packs;
             CREATE VIEW packs AS
             WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n)
             SELECT 1 AS id, 'a' AS network, 'a' AS bot_key, x AS number, 'a' AS bot,
                 'a' AS file_name, 1 AS approximate_size, 1 AS last_seen
             FROM n;",
        )
        .unwrap();

    let answer = get_while_waiting(&web, "/api/packs?q=word").await;

    assert_answer(&answer, 503, r#"{"error":"unavailable"}"#);
    database
        .execute_batch(
            "DROP VIEW packs;
             CREATE TABLE packs (id, network, bot_key, number, bot, file_name,
                 approximate_size, last_seen);",
        )
        .unwrap();
    // The first search has let go of the reader.
    let answer = get_while_waiting(&web, "/api/packs?q=word").await;
    assert_answer(&answer, 200, r#"{"packs":[],"next":null}"#);
}

#[tokio::test]
async fn closes_its_port_when_stopped() {
    let web = serve("stopped");
    assert_eq!(get(web.address, "/api/token").await.status, 204);

    web.stop.send(true).unwrap();
    timeout(REAL_LIMIT, web.served).await.unwrap().unwrap();

    assert!(TcpStream::connect(web.address).await.is_err());
}
