//! One request over a connection of its own. There are no redirects and no proxies, and
//! nothing of the answer is trusted: its length and its time are limited.

use std::future::poll_fn;
use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, HttpBody};
use axum::http::header::{ACCEPT, CONNECTION, CONTENT_TYPE, HOST, RETRY_AFTER, USER_AGENT};
use axum::http::{Method, Request};
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout_at};
use tokio_rustls::TlsConnector;
use url::Host;

use super::address::Address;
use super::{Failure, MAX_OUTPUT, read};

/// The longest answer in bytes. What a command adds to it fits into [`MAX_OUTPUT`].
pub(super) const MAX_ANSWER: usize = MAX_OUTPUT - 1024 * 1024;

/// A server that is there accepts a connection sooner.
const CONNECT: Duration = Duration::from_secs(10);

const MAX_CA_FILE: usize = 1024 * 1024;

/// The header that makes it safe to repeat a change (ADR-0068 point 5).
const IDEMPOTENCY_KEY: &str = "idempotency-key";

pub(super) struct Message {
    pub method: Method,
    pub target: String,
    pub key: Option<String>,
    pub body: String,
}

pub(super) struct Reply {
    pub status: u16,
    /// Whether it is an error in the form of the API.
    pub is_problem: bool,
    pub retry_after: Option<Duration>,
    pub body: Vec<u8>,
}

/// Why there is no answer.
pub(super) enum Failed {
    /// The server has not seen the request.
    NotSent(String),
    /// The server may have seen the request and carried it out.
    Lost(String),
    /// As [`Self::Lost`], but the same will come again.
    Unusable(String),
}

/// Trusts the public certificate authorities, and those in `ca_file`.
pub(super) fn tls(ca_file: Option<&Path>) -> Result<Arc<ClientConfig>, Failure> {
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.into(),
    };
    if let Some(path) = ca_file {
        let unusable = || {
            Failure::Usage(
                "the file with certificates has no usable certificate in PEM form".into(),
            )
        };
        let content = read(path, MAX_CA_FILE)?;
        if content.len() > MAX_CA_FILE {
            return Err(unusable());
        }
        let known = roots.len();
        for certificate in CertificateDer::pem_slice_iter(&content) {
            let certificate = certificate.map_err(|_| unusable())?;
            roots.add(certificate).map_err(|_| unusable())?;
        }
        if roots.len() == known {
            return Err(unusable());
        }
    }
    // Deprecated for having no key exchange against quantum computers. The connections to
    // the database use it, too, and the other provider needs a C toolchain (ADR-0018).
    #[expect(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| Failure::Internal(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Sends a message and reads the whole answer.
pub(super) async fn exchange(
    address: &Address,
    tls: Option<&Arc<ClientConfig>>,
    message: &Message,
    deadline: Instant,
) -> Result<Reply, Failed> {
    let request = request(address, message)?;
    let connect_until = deadline.min(Instant::now() + CONNECT);
    let slow = |_| Failed::NotSent("no connection in time".into());
    let stream = timeout_at(connect_until, connect(address))
        .await
        .map_err(slow)?
        .map_err(|error| Failed::NotSent(error.to_string()))?;
    let Some(tls) = tls else {
        return talk(stream, request, deadline).await;
    };
    let name = match &address.host {
        Host::Domain(name) => ServerName::try_from(name.clone())
            .map_err(|_| Failed::NotSent("no certificate can have the name of this host".into()))?,
        Host::Ipv4(ip) => IpAddr::V4(*ip).into(),
        Host::Ipv6(ip) => IpAddr::V6(*ip).into(),
    };
    let stream = TlsConnector::from(tls.clone()).connect(name, stream);
    let stream = timeout_at(connect_until, stream)
        .await
        .map_err(slow)?
        .map_err(|error| Failed::NotSent(format!("no secure connection: {error}")))?;
    talk(stream, request, deadline).await
}

async fn connect(address: &Address) -> io::Result<TcpStream> {
    let port = address.port;
    match &address.host {
        Host::Domain(name) => TcpStream::connect((name.as_str(), port)).await,
        Host::Ipv4(ip) => TcpStream::connect((*ip, port)).await,
        Host::Ipv6(ip) => TcpStream::connect((*ip, port)).await,
    }
}

fn request(address: &Address, message: &Message) -> Result<Request<Body>, Failed> {
    let mut request = Request::builder()
        .method(&message.method)
        .uri(&message.target)
        .header(HOST, &address.authority)
        .header(USER_AGENT, concat!("agata/", env!("CARGO_PKG_VERSION")))
        .header(ACCEPT, "application/json, application/problem+json")
        .header(CONNECTION, "close");
    if let Some(key) = &message.key {
        request = request.header(IDEMPOTENCY_KEY, key);
    }
    let body = if message.body.is_empty() {
        Body::empty()
    } else {
        request = request.header(CONTENT_TYPE, "application/json");
        Body::from(message.body.clone())
    };
    // Everything in it is escaped or checked, so only a very long address can fail.
    request
        .body(body)
        .map_err(|_| Failed::NotSent("the request cannot be written".into()))
}

async fn talk(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    request: Request<Body>,
    deadline: Instant,
) -> Result<Reply, Failed> {
    let answer = async {
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
        let mut answer = pin!(async move {
            let (head, body) = sender.send_request(request).await?.into_parts();
            Ok((head, receive(body).await?))
        });
        let mut connection = pin!(connection);
        // The connection only works while somebody waits for it. When it ends, the answer
        // is complete or has an error of its own.
        tokio::select! {
            biased;
            answer = &mut answer => answer,
            _ = &mut connection => answer.await,
        }
    };
    let (head, body) = timeout_at(deadline, answer)
        .await
        .map_err(|_| Failed::Lost("the answer did not come in time".into()))?
        .map_err(|error: hyper::Error| {
            if error.is_parse() {
                Failed::Unusable("the answer is not HTTP".into())
            } else {
                Failed::Lost("the connection was lost before the end of the answer".into())
            }
        })?;
    let Some(body) = body else {
        let message = format!("the answer is longer than {MAX_ANSWER} bytes");
        return Err(Failed::Unusable(message));
    };
    let header = |name| head.headers.get(name).and_then(|value| value.to_str().ok());
    let kind = header(CONTENT_TYPE).and_then(|kind| kind.split(';').next());
    Ok(Reply {
        status: head.status.as_u16(),
        is_problem: kind
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/problem+json")),
        retry_after: header(RETRY_AFTER)
            .and_then(|seconds| seconds.parse().ok())
            .map(Duration::from_secs),
        body,
    })
}

/// `None` if the body is too long.
async fn receive(mut body: Incoming) -> Result<Option<Vec<u8>>, hyper::Error> {
    let mut bytes = Vec::new();
    while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        if let Ok(data) = frame?.into_data() {
            if data.len() > MAX_ANSWER - bytes.len() {
                return Ok(None);
            }
            bytes.extend_from_slice(&data);
        }
    }
    Ok(Some(bytes))
}
