//! The web UI, which the binary carries (ADR-0008), and the headers that protect
//! browsers.
//!
//! A path is compared as it comes with the list of the files: nothing is decoded or
//! resolved, and nothing is read from disk.

use axum::body::{Body, Bytes};
use axum::http::header::{
    ACCEPT, ALLOW, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY,
    X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

use super::problem::Problem;

/// The files of a UI: their path without the first `/`, and their bytes.
pub type Files = &'static [(&'static str, &'static [u8])];

/// The files of `web/dist` when the server was built, or none.
pub const EMBEDDED: Files = include!(concat!(env!("OUT_DIR"), "/ui_files.rs"));

/// The first parts of paths that belong to programs and not to the UI.
const RESERVED: [&str; 3] = ["api", "health", "engine-rest"];

/// Vite puts a hash of the content into the names of the files here.
const HASHED: &str = "assets/";

const INDEX: &str = "index.html";

const NO_UI: &str = "<!doctype html>
<html lang=\"en\">
<meta charset=\"utf-8\">
<title>Agata</title>
<h1>Agata is running without its web UI</h1>
<p>To get it, run <code>npm ci</code> and <code>npm run build</code> in <code>web/</code>,
and then build Agata again.</p>
<p>The API is below <a href=\"/api/v1/info\">/api/v1</a>.</p>
";

/// Own files only, and no inline scripts or styles.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
    img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'";

/// Answers every path that no route of the API has.
pub fn answer(files: Files, method: &Method, uri: &Uri, headers: &HeaderMap) -> Response {
    let path = uri.path().strip_prefix('/').unwrap_or(uri.path());
    let first = path.split('/').next().unwrap_or_default();
    if RESERVED.iter().any(|name| first.eq_ignore_ascii_case(name)) {
        return no_such_route();
    }
    if *method != Method::GET && *method != Method::HEAD {
        let detail = "This address has no such method.";
        let problem = Problem::new(StatusCode::METHOD_NOT_ALLOWED, "method-not-allowed", detail);
        let allow = [(ALLOW, HeaderValue::from_static("GET, HEAD"))];
        return (allow, problem).into_response();
    }
    let find = |name: &str| files.iter().find(|(file, _)| *file == name).copied();
    let is_hashed = path.starts_with(HASHED);
    // Any other path is a page of the UI, but only for a browser that opens it: a probe or
    // a worker with a wrong address must not take a page for a success. A missing script or
    // style is no page either.
    let is_page = path.is_empty() || (!is_hashed && wants_page(headers));
    match find(path).or_else(|| if is_page { find(INDEX) } else { None }) {
        Some((name, bytes)) => {
            let caching = if is_hashed {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            file_answer(content_type(name), caching, bytes)
        }
        None if !is_page => no_such_route(),
        None => file_answer(content_type(INDEX), "no-cache", NO_UI.as_bytes()),
    }
}

/// A browser that opens a page names HTML, and hardly anybody else does.
fn wants_page(headers: &HeaderMap) -> bool {
    let mut accepted = headers.get_all(ACCEPT).iter();
    accepted.any(|value| {
        value
            .to_str()
            .is_ok_and(|value| value.contains("text/html"))
    })
}

fn no_such_route() -> Response {
    let detail = "The API has no such address.";
    Problem::new(StatusCode::NOT_FOUND, "no-such-route", detail).into_response()
}

fn file_answer(kind: &'static str, caching: &'static str, bytes: &'static [u8]) -> Response {
    let headers = [
        (CONTENT_TYPE, HeaderValue::from_static(kind)),
        (CACHE_CONTROL, HeaderValue::from_static(caching)),
    ];
    (headers, Body::from(Bytes::from_static(bytes))).into_response()
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("txt") => "text/plain; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// The headers of every answer. A browser must not take an answer for something else
/// than it says, put it into a frame, or let it load anything from elsewhere. Nobody keeps
/// an answer that does not allow it.
pub async fn secure(mut response: Response) -> Response {
    let resource_policy = HeaderName::from_static("cross-origin-resource-policy");
    let opener_policy = HeaderName::from_static("cross-origin-opener-policy");
    let headers = response.headers_mut();
    if !headers.contains_key(CACHE_CONTROL) {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    for (name, value) in [
        (CONTENT_SECURITY_POLICY, POLICY),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (X_FRAME_OPTIONS, "DENY"),
        (REFERRER_POLICY, "same-origin"),
        (resource_policy, "same-origin"),
        (opener_policy, "same-origin"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}
