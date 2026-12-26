//! The web UI through real connections (ADR-0008), with a few files instead of the
//! built UI, so that these tests need neither Node.js nor PostgreSQL.

use std::net::SocketAddr;
use std::sync::Arc;

use agata_server::http::limits::Limits;
use agata_server::http::origin::{Allowed, guard};
use agata_server::http::{self, ui};
use axum::Router;
use axum::http::{HeaderMap, Method, Uri};
use axum::middleware;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const INDEX: &str = "<!doctype html><title>test</title>";
const SCRIPT: &str = "console.log(1)";

const FILES: ui::Files = &[
    ("index.html", INDEX.as_bytes()),
    ("favicon.svg", b"<svg/>"),
    ("assets/index-Ab_1.js", SCRIPT.as_bytes()),
    ("assets/index-Ab_1.css", b"a{}"),
    ("assets/font-Ab_1.woff2", b"wOF2"),
    ("licenses/Font-OFL.txt", b"OFL"),
    ("licenses/NOTICE", b"notice"),
];

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
    img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'";

const LONG: &str = "public, max-age=31536000, immutable";

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    /// The value of a header, or nothing.
    fn header(&self, name: &str) -> &str {
        let lines = self.head.lines().filter_map(|line| line.split_once(": "));
        let mut values = lines.filter(|(key, _)| key.eq_ignore_ascii_case(name));
        values.next().map_or("", |(_, value)| value)
    }

    #[track_caller]
    fn is_secured(&self) {
        assert_eq!(self.header("content-security-policy"), CSP);
        assert_eq!(self.header("x-content-type-options"), "nosniff");
        assert_eq!(self.header("x-frame-options"), "DENY");
        assert_eq!(self.header("referrer-policy"), "same-origin");
        assert_eq!(self.header("cross-origin-resource-policy"), "same-origin");
        assert_eq!(self.header("cross-origin-opener-policy"), "same-origin");
    }

    #[track_caller]
    fn is_index(&self) {
        assert_eq!(self.status, 200, "{}", self.head);
        assert_eq!(self.header("content-type"), "text/html; charset=utf-8");
        assert_eq!(self.header("cache-control"), "no-cache");
        assert_eq!(self.body, INDEX);
        self.is_secured();
    }

    #[track_caller]
    fn is_problem(&self, status: u16, code: &str) {
        assert_eq!(self.status, status, "{}", self.head);
        assert_eq!(self.header("content-type"), "application/problem+json");
        assert!(
            self.body.contains(&format!("\"code\":\"{code}\"")),
            "{}",
            self.body
        );
        assert_eq!(self.header("cache-control"), "no-store");
        self.is_secured();
    }
}

/// A server with these files, protected as the real one.
async fn server(files: ui::Files) -> SocketAddr {
    let allowed = Allowed::new(&["agata.internal".to_owned()], &[]).expect("valid");
    let app = Router::new()
        .fallback(
            move |method: Method, uri: Uri, headers: HeaderMap| async move {
                ui::answer(files, &method, &uri, &headers)
            },
        )
        .layer(middleware::from_fn_with_state(Arc::new(allowed), guard))
        .layer(middleware::map_response(ui::secure));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("an address");
    let limits = Arc::new(Limits::default());
    tokio::spawn(http::serve(listener, app, limits, std::future::pending()));
    address
}

async fn send(address: SocketAddr, line: &str, host: &str) -> Answer {
    let mut stream = TcpStream::connect(address).await.expect("connected");
    let request = format!("{line} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("sent");
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.expect("an answer");
    let text = String::from_utf8(bytes).expect("text");
    let (head, body) = text.split_once("\r\n\r\n").expect("a head");
    Answer {
        status: head[9..12].parse().expect("a status"),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

async fn get(address: SocketAddr, path: &str) -> Answer {
    send(address, &format!("GET {path}"), "localhost").await
}

/// As a browser that opens a page.
async fn open(address: SocketAddr, path: &str) -> Answer {
    let host = "localhost\r\nAccept: text/html,application/xhtml+xml,*/*;q=0.8";
    send(address, &format!("GET {path}"), host).await
}

#[tokio::test]
async fn the_root_and_unknown_paths_of_the_ui_are_the_index() {
    let server = server(FILES).await;
    for path in [
        "/",
        "/index.html",
        "/tasks",
        "/operate/instances/1?x=%2F",
        "/apis",
        "/healthy",
        "/engine-rest-x",
        "/assets",
    ] {
        open(server, path).await.is_index();
    }
    get(server, "/").await.is_index();
}

/// A probe or a worker with a wrong address has to notice it.
#[tokio::test]
async fn programs_get_no_page_for_a_wrong_address() {
    let server = server(FILES).await;
    for path in [
        "/healthz",
        "/readyz",
        "//health/ready",
        "//api/v1/info",
        "/tasks",
        "/assets",
    ] {
        get(server, path).await.is_problem(404, "no-such-route");
    }
    for path in ["/API/v1/info", "/Health/ready", "/Engine-Rest/engine"] {
        open(server, path).await.is_problem(404, "no-such-route");
    }
}

#[tokio::test]
async fn files_have_their_types_and_only_hashed_ones_are_kept_for_long() {
    let server = server(FILES).await;
    for (path, kind, caching, body) in [
        (
            "assets/index-Ab_1.js",
            "text/javascript; charset=utf-8",
            LONG,
            SCRIPT,
        ),
        (
            "assets/index-Ab_1.css",
            "text/css; charset=utf-8",
            LONG,
            "a{}",
        ),
        ("assets/font-Ab_1.woff2", "font/woff2", LONG, "wOF2"),
        ("favicon.svg", "image/svg+xml", "no-cache", "<svg/>"),
        (
            "licenses/Font-OFL.txt",
            "text/plain; charset=utf-8",
            "no-cache",
            "OFL",
        ),
        (
            "licenses/NOTICE",
            "application/octet-stream",
            "no-cache",
            "notice",
        ),
    ] {
        let answer = get(server, &format!("/{path}?v=1")).await;
        assert_eq!(answer.status, 200, "{path}");
        assert_eq!(answer.header("content-type"), kind, "{path}");
        assert_eq!(answer.header("cache-control"), caching, "{path}");
        assert_eq!(answer.body, body, "{path}");
        answer.is_secured();
    }
}

#[tokio::test]
async fn the_api_the_health_checks_and_engine_rest_stay_problem_documents() {
    let server = server(FILES).await;
    for path in [
        "/api",
        "/api/",
        "/api/v1/nothing",
        "/api/v2",
        "/health",
        "/health/nothing",
        "/engine-rest",
        "/engine-rest/process-definition",
    ] {
        get(server, path).await.is_problem(404, "no-such-route");
        let line = format!("POST {path}");
        let posted = send(server, &line, "localhost").await;
        posted.is_problem(404, "no-such-route");
    }
}

#[tokio::test]
async fn a_missing_asset_is_not_the_index() {
    let server = server(FILES).await;
    for path in ["/assets/", "/assets/index-old.js", "/assets/x/y.css"] {
        get(server, path).await.is_problem(404, "no-such-route");
    }
}

#[tokio::test]
async fn head_has_the_headers_of_get_and_no_body() {
    let server = server(FILES).await;
    for path in ["/", "/assets/index-Ab_1.js", "/api/x"] {
        let got = get(server, path).await;
        let head = send(server, &format!("HEAD {path}"), "localhost").await;
        assert_eq!(head.status, got.status, "{path}");
        assert_eq!(head.body, "", "{path}");
        for name in ["content-type", "content-length", "cache-control"] {
            assert_eq!(head.header(name), got.header(name), "{path} {name}");
        }
        assert_eq!(head.header("content-length"), got.body.len().to_string());
        head.is_secured();
    }
}

#[tokio::test]
async fn the_ui_has_no_other_methods() {
    let server = server(FILES).await;
    for method in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS", "TRACE"] {
        for path in ["/", "/tasks", "/assets/index-Ab_1.js"] {
            let answer = send(server, &format!("{method} {path}"), "localhost").await;
            answer.is_problem(405, "method-not-allowed");
            assert_eq!(answer.header("allow"), "GET, HEAD");
        }
    }
}

/// Paths are compared as they come. Nothing is decoded or resolved, and there is no
/// folder to leave.
#[tokio::test]
async fn encoded_paths_and_dots_reach_no_other_file() {
    let server = server(FILES).await;
    for path in [
        "/..",
        "/../Cargo.toml",
        "/%2e%2e/%2e%2e/etc/passwd",
        "/..%2f..%2fetc%2fpasswd",
        "/.%2e/x",
        "/assets%2Findex-Ab_1.js",
        "/%61ssets/index-Ab_1.js",
        "//assets/index-Ab_1.js",
        "/%61pi/v1/info",
        "//api/v1/info",
        "/%00",
        "/%ff",
    ] {
        open(server, path).await.is_index();
        get(server, path).await.is_problem(404, "no-such-route");
    }
    for path in [
        "/assets/../index.html",
        "/assets/%2e%2e/favicon.svg",
        "/assets/%69ndex-Ab_1.js",
        "/assets//index-Ab_1.js",
        "/assets/index-Ab_1.js/",
    ] {
        get(server, path).await.is_problem(404, "no-such-route");
    }
}

#[tokio::test]
async fn a_foreign_host_gets_nothing() {
    let server = server(FILES).await;
    for path in ["/", "/assets/index-Ab_1.js", "/tasks"] {
        let answer = send(server, &format!("GET {path}"), "evil.example").await;
        answer.is_problem(403, "host-not-allowed");
    }
    send(server, "GET /", "agata.internal:8080")
        .await
        .is_index();
}

#[tokio::test]
async fn without_a_built_ui_the_start_page_says_how_to_get_one() {
    let server = server(&[]).await;
    for path in ["/", "/tasks"] {
        let answer = open(server, path).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.header("content-type"), "text/html; charset=utf-8");
        assert_eq!(answer.header("cache-control"), "no-cache");
        assert!(answer.body.contains("npm run build"), "{}", answer.body);
        // The policy would block them.
        assert!(!answer.body.contains("<style") && !answer.body.contains("<script"));
        answer.is_secured();
    }
    for path in ["/assets/index-Ab_1.js", "/api/x"] {
        get(server, path).await.is_problem(404, "no-such-route");
    }
}

/// The policy allows no inline styles, also not in the icon.
#[test]
fn the_icon_needs_no_inline_style() {
    let icon = include_str!("../../../web/public/favicon.svg");
    assert!(!icon.contains("style=") && !icon.contains("<style"));
}

/// The build script finds the files of `web/dist`. CI builds with a small one
/// (`AGATA_TEST_UI`), because it has no Node.js there.
#[test]
fn the_binary_has_the_files_that_were_built() {
    let names: Vec<_> = ui::EMBEDDED.iter().map(|(name, _)| *name).collect();
    if std::env::var_os("AGATA_TEST_UI").is_some() {
        assert_eq!(names, ["assets/test-1.js", "index.html"]);
        assert_eq!(ui::EMBEDDED[0].1.trim_ascii(), b"test");
    } else {
        assert!(
            names.is_empty() || names.contains(&"index.html"),
            "{names:?}"
        );
    }
}
