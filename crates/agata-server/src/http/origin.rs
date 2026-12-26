//! Which requests come from outside (ADR-0069 points 3 and 4). A website in a
//! browser on this computer must not be able to use the API.

use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::problem::Problem;

/// The names of this server, and the websites that can use it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowed {
    hosts: HashSet<String>,
    origins: HashSet<String>,
}

/// A setting that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AllowedError {
    #[error("allowed_hosts: {0:?} is not a name such as \"agata.example.com\", without a port")]
    Host(String),
    #[error("allowed_origins: {0:?} is not an address such as \"https://app.example.com\"")]
    Origin(String),
}

impl Allowed {
    /// # Errors
    ///
    /// If an entry could never match anything.
    pub fn new(hosts: &[String], origins: &[String]) -> Result<Self, AllowedError> {
        let host = |host: &String| {
            let host_name = host.to_ascii_lowercase();
            if is_name(&host_name) {
                Ok(host_name)
            } else {
                Err(AllowedError::Host(host.clone()))
            }
        };
        let origin = |origin: &String| {
            let normal = Origin::parse(origin).ok_or(AllowedError::Origin(origin.clone()))?;
            Ok(normal.to_string())
        };
        Ok(Self {
            hosts: hosts.iter().map(host).collect::<Result<_, _>>()?,
            origins: origins.iter().map(origin).collect::<Result<_, _>>()?,
        })
    }

    /// What a browser may ask for from another address.
    pub fn origins(&self) -> Vec<HeaderValue> {
        let values = self.origins.iter();
        values.filter_map(|origin| origin.parse().ok()).collect()
    }

    fn check(&self, method: &Method, uri: &Uri, headers: &HeaderMap) -> Result<(), Problem> {
        let host = the_only(headers, &HOST);
        // A request can name the server in its first line, too.
        let of_uri = uri.authority().map(|authority| authority.as_str());
        let is_own = |host: &str| Host::parse(host).is_some_and(|host| self.is_own(&host));
        if !host.is_some_and(is_own) || !of_uri.is_none_or(is_own) {
            return Err(Problem::new(
                StatusCode::FORBIDDEN,
                "host-not-allowed",
                "The Host header is missing or names another server. The setting allowed_hosts adds names.",
            ));
        }
        let other_website = || {
            Err(Problem::new(
                StatusCode::FORBIDDEN,
                "origin-not-allowed",
                "The request comes from another website. The setting allowed_origins adds addresses.",
            ))
        };
        if !headers.contains_key(ORIGIN) {
            // A browser leaves the origin out, for example for an image, but says this.
            let is = |name, value| headers.get(name).is_some_and(|v| v == value);
            // Somebody follows a link. The other website sees nothing of the answer.
            let is_link = matches!(*method, Method::GET | Method::HEAD)
                && is("sec-fetch-mode", "navigate")
                && is("sec-fetch-dest", "document");
            return if is("sec-fetch-site", "cross-site") && !is_link {
                other_website()
            } else {
                Ok(())
            };
        }
        let origin = the_only(headers, &ORIGIN).and_then(Origin::parse);
        let is_allowed = origin.is_some_and(|origin| {
            let own = host.and_then(Host::parse);
            // The server speaks only HTTP. Behind a proxy with TLS, the setting is needed.
            origin.scheme == "http" && Some(&origin.host) == own.as_ref()
                || self.origins.contains(&origin.to_string())
        });
        if is_allowed { Ok(()) } else { other_website() }
    }

    fn is_own(&self, host: &Host) -> bool {
        host.name == "localhost" || host.is_address || self.hosts.contains(&host.name)
    }
}

/// The value of a header that must be there once.
fn the_only<'h>(headers: &'h HeaderMap, name: &axum::http::HeaderName) -> Option<&'h str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    value.to_str().ok()
}

/// A name in small letters, as in DNS.
fn is_name(name: &str) -> bool {
    let is_letter = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b);
    !name.is_empty() && name.bytes().all(is_letter)
}

/// `name`, `1.2.3.4` or `[::1]`, with or without a port.
#[derive(Debug, PartialEq, Eq)]
struct Host {
    /// In small letters.
    name: String,
    is_address: bool,
    port: u16,
}

impl Host {
    fn parse(text: &str) -> Option<Self> {
        Self::with_default(text, 80)
    }

    fn with_default(text: &str, default: u16) -> Option<Self> {
        // In an IPv6 address, there are colons before the `]`.
        let end = text.rfind(']').map_or(0, |at| at + 1);
        let (name, port) = match text[end..].find(':') {
            Some(at) => (&text[..end + at], text[end + at + 1..].parse().ok()?),
            None => (text, default),
        };
        let name = name.to_ascii_lowercase();
        let ipv6 = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
        let is_address = match ipv6 {
            Some(address) => address.parse::<Ipv6Addr>().is_ok(),
            None => name.parse::<Ipv4Addr>().is_ok(),
        };
        (is_address || is_name(&name)).then_some(Self {
            name,
            is_address,
            port,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Origin {
    scheme: &'static str,
    host: Host,
}

impl Origin {
    fn parse(text: &str) -> Option<Self> {
        let (scheme, host) = text.split_once("://")?;
        let (scheme, port) = [("http", 80), ("https", 443)]
            .into_iter()
            .find(|(known, _)| scheme.eq_ignore_ascii_case(known))?;
        let host = Host::with_default(host, port)?;
        Some(Self { scheme, host })
    }
}

/// As a browser writes it.
impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}://{}", self.scheme, self.host.name)?;
        match (self.scheme, self.host.port) {
            ("http", 80) | ("https", 443) => Ok(()),
            (_, port) => write!(f, ":{port}"),
        }
    }
}

/// Refuses requests from other websites before anything else looks at them.
pub async fn guard(State(allowed): State<Arc<Allowed>>, request: Request, next: Next) -> Response {
    match allowed.check(request.method(), request.uri(), request.headers()) {
        Ok(()) => next.run(request).await,
        Err(problem) => problem.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue, Method, Uri};

    use super::{Allowed, AllowedError};

    fn allowed() -> Allowed {
        let hosts = ["Agata.internal".to_owned()];
        let origins = ["https://app.example.com:443".to_owned()];
        Allowed::new(&hosts, &origins).expect("valid settings")
    }

    #[track_caller]
    fn check(uri: &str, headers: &[(&'static str, &str)]) -> &'static str {
        check_method(&Method::GET, uri, headers)
    }

    #[track_caller]
    fn check_method(method: &Method, uri: &str, headers: &[(&'static str, &str)]) -> &'static str {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(*name, HeaderValue::from_str(value).expect("a header"));
        }
        let uri: Uri = uri.parse().expect("a URI");
        match allowed().check(method, &uri, &map) {
            Ok(()) => "ok",
            Err(problem) => problem.code(),
        }
    }

    #[test]
    fn only_addresses_and_names_of_this_server() {
        for host in [
            "127.0.0.1:8080",
            "127.0.0.1",
            "192.168.1.5:80",
            "[::1]:8080",
            "[::1]",
            "localhost:5173",
            "LOCALHOST",
            "agata.internal",
            "AGATA.internal:8080",
        ] {
            assert_eq!(check("/", &[("host", host)]), "ok", "{host}");
        }
        for host in [
            "",
            "example.com",
            "example.com:8080",
            "localhost.example.com",
            "x.agata.internal",
            "127.0.0.1.example.com",
            "127.0.0.1:x",
            "127.0.0.1:99999",
            "127.0.0.1:80:80",
            "user@localhost",
            "localhost/",
            "::1",
            "[::1",
            "[localhost]",
            "[::1]x",
        ] {
            assert_eq!(check("/", &[("host", host)]), "host-not-allowed", "{host}");
        }
        assert_eq!(check("/", &[]), "host-not-allowed");
        let twice = [("host", "localhost"), ("host", "localhost")];
        assert_eq!(check("/", &twice), "host-not-allowed");
        // The first line of the request counts, too.
        let own = [("host", "localhost")];
        assert_eq!(check("http://localhost/", &own), "ok");
        assert_eq!(check("http://example.com/", &own), "host-not-allowed");
    }

    #[test]
    fn only_the_own_website_and_those_that_are_allowed() {
        let from = |host, origin| check("/", &[("host", host), ("origin", origin)]);
        for (host, origin) in [
            ("localhost:5173", "http://localhost:5173"),
            ("localhost", "http://localhost:80"),
            ("localhost:80", "http://localhost"),
            ("[::1]:8080", "http://[::1]:8080"),
            ("localhost:8080", "https://app.example.com"),
        ] {
            assert_eq!(from(host, origin), "ok", "{origin}");
        }
        for origin in [
            "http://localhost:5173",
            "http://localhost",
            "https://localhost:8080",
            "http://127.0.0.1:8080",
            "http://app.example.com",
            "https://app.example.com:8443",
            "https://app.example.com.evil.example",
            "null",
            "",
            "file://",
            "http://localhost:8080/",
        ] {
            assert_eq!(
                from("localhost:8080", origin),
                "origin-not-allowed",
                "{origin}"
            );
        }
        let own = "http://localhost";
        let twice = [("host", "localhost"), ("origin", own), ("origin", own)];
        assert_eq!(check("/", &twice), "origin-not-allowed");
    }

    #[test]
    fn a_request_without_an_origin_can_still_be_from_another_website() {
        let host = ("host", "localhost");
        let from = |site| check("/", &[host, ("sec-fetch-site", site)]);
        for site in ["same-origin", "same-site", "none"] {
            assert_eq!(from(site), "ok", "{site}");
        }
        assert_eq!(from("cross-site"), "origin-not-allowed");

        let site = ("sec-fetch-site", "cross-site");
        let load = |method, mode, dest| {
            let headers = [
                host,
                site,
                ("sec-fetch-mode", mode),
                ("sec-fetch-dest", dest),
            ];
            check_method(&method, "/", &headers)
        };
        assert_eq!(load(Method::GET, "navigate", "document"), "ok");
        for (method, mode, dest) in [
            (Method::GET, "navigate", "iframe"),
            (Method::GET, "no-cors", "image"),
            (Method::GET, "no-cors", "document"),
            (Method::POST, "navigate", "document"),
        ] {
            assert_eq!(
                load(method, mode, dest),
                "origin-not-allowed",
                "{mode} {dest}"
            );
        }
        let origin = ("origin", "https://app.example.com");
        assert_eq!(check("/", &[host, site, origin]), "ok");
    }

    #[test]
    fn settings_that_never_match_are_errors() {
        for host in ["", "a:80", "http://a", "*", "a/b", "[::1]"] {
            let error = Allowed::new(&[host.into()], &[]).expect_err("an error");
            assert_eq!(error, AllowedError::Host(host.into()));
        }
        for origin in ["", "a", "a.example", "*", "https://a/", "ftp://a", "null"] {
            let error = Allowed::new(&[], &[origin.into()]).expect_err("an error");
            assert_eq!(error, AllowedError::Origin(origin.into()));
        }
    }
}
