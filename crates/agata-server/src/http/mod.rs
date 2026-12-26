//! Serving HTTP/1.1 to clients that nobody can trust (NFR-15).
//!
//! `axum::serve` has no settings for the time that a client can take and for the
//! memory of a connection, so this uses `hyper` directly, as `axum` does.
//!
//! Memory counts for the client that has caused it, as a [`Share`]. A handler ends when
//! its client leaves, but not the work that it has begun, so the share always moves to
//! whoever has the data (`agata_engine::services`):
//!
//! - of a request: from reading its body until its command or deployment is done,
//! - of an answer: from before the database is read until the last byte is sent.
//!
//! The answer of a change is small and has no share. So whatever has happened is
//! reported, also if there is no room.

pub mod body;
pub mod limits;
pub mod origin;
pub mod problem;
pub mod ui;

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use axum::{Extension, Router};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, Sleep, sleep, sleep_until};

use body::time_for;
use limits::{Client, Limits, Share, Shares};

/// Serves until `stop`, and then until all requests have ended. Requests know their
/// [`Client`] by an extension.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    limits: Arc<Limits>,
    stop: impl Future<Output = ()>,
) {
    let mut stop = std::pin::pin!(stop);
    let shares = Shares::new(limits.connections);
    let (stopping, _) = watch::channel(false);
    let mut connections = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            () = &mut stop => break,
            // Forgets those that have ended.
            Some(_) = connections.join_next() => continue,
            accepted = listener.accept() => accepted,
        };
        let (stream, address) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                if !is_of_connection(&error) {
                    // Usually there are too many open files. Some may be closed soon.
                    tracing::error!(%error, "no connection can be accepted");
                    sleep(Duration::from_secs(1)).await;
                }
                continue;
            }
        };
        let client = Client::from(address);
        // One connection too many is closed at once.
        if let Some(share) = shares.try_take(client, 1) {
            let app = app.clone().layer(Extension(client));
            let connection = connection(stream, app, limits.clone(), stopping.subscribe());
            connections.spawn(async move {
                connection.await;
                drop(share);
            });
        }
    }
    drop(listener);
    stopping.send_replace(true);
    while connections.join_next().await.is_some() {}
}

fn is_of_connection(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

async fn connection(
    stream: TcpStream,
    app: Router,
    limits: Arc<Limits>,
    mut stopping: watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    let stream = Paced::new(stream, limits.patience, limits.rate);
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(limits.head)
        .max_buf_size(limits.max_head)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app));
    let mut connection = std::pin::pin!(connection);
    // An error is one of the client.
    tokio::select! {
        _ = connection.as_mut() => return,
        _ = stopping.wait_for(|stopping| *stopping) => {}
    }
    connection.as_mut().graceful_shutdown();
    let _ = connection.await;
}

/// A stream that ends if the client does not take what is written.
///
/// The client has a credit of time. Waiting for it uses the credit up, and every byte
/// that it takes gives some back. So a client that takes one byte now and then cannot
/// keep an answer in memory.
struct Paced<S> {
    stream: S,
    patience: Duration,
    rate: usize,
    credit: Duration,
    /// Since when the server has waited, and until when it will.
    waiting: Option<(Instant, Pin<Box<Sleep>>)>,
}

impl<S> Paced<S> {
    fn new(stream: S, patience: Duration, rate: usize) -> Self {
        Self {
            stream,
            patience,
            rate,
            credit: patience,
            waiting: None,
        }
    }

    fn check(
        &mut self,
        context: &mut Context<'_>,
        written: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        match written {
            Poll::Ready(Ok(bytes)) => {
                if let Some((since, _)) = self.waiting.take() {
                    self.credit = self.credit.saturating_sub(since.elapsed());
                }
                let credit = self.credit + time_for(bytes, self.rate);
                self.credit = credit.min(self.patience);
                Poll::Ready(Ok(bytes))
            }
            Poll::Ready(error) => Poll::Ready(error),
            Poll::Pending => {
                let credit = self.credit;
                let (_, end) = self.waiting.get_or_insert_with(|| {
                    let now = Instant::now();
                    (now, Box::pin(sleep_until(now + credit)))
                });
                let waited = end.as_mut().poll(context);
                waited.map(|()| Err(io::ErrorKind::TimedOut.into()))
            }
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Paced<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(context, buffer)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Paced<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write(context, bytes);
        self.check(context, written)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        slices: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write_vectored(context, slices);
        self.check(context, written)
    }

    /// So `hyper` does not copy an answer before it writes it.
    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

/// The bytes of an answer with their share, which is free when the last byte is
/// sent or the client is gone.
struct Held {
    bytes: Vec<u8>,
    _share: Share,
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

/// An answer that counts as long as it is in memory.
pub fn held_answer(status: StatusCode, bytes: Vec<u8>, share: Share) -> Response {
    let held = Held {
        bytes,
        _share: share,
    };
    answer(status, Bytes::from_owner(held))
}

/// An answer that is so small that it does not count.
pub fn small_answer(status: StatusCode, bytes: Vec<u8>) -> Response {
    answer(status, bytes.into())
}

fn answer(status: StatusCode, bytes: Bytes) -> Response {
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    let json = HeaderValue::from_static("application/json");
    response.headers_mut().insert(CONTENT_TYPE, json);
    response
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    use super::Paced;

    /// 1,000 bytes per second, and 10 s of patience. The time is not real.
    async fn send(length: usize, each: usize, pause: Duration) -> Result<(), ErrorKind> {
        let (server, mut client) = duplex(1);
        let mut server = Paced::new(server, Duration::from_secs(10), 1_000);
        let reader = tokio::spawn(async move {
            let mut buffer = vec![0; each];
            while client.read_exact(&mut buffer).await.is_ok() {
                tokio::time::sleep(pause).await;
            }
        });
        let sent = server.write_all(&vec![0; length]).await;
        reader.abort();
        sent.map_err(|error| error.kind())
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_is_too_slow_loses_its_answer() {
        let second = Duration::from_secs(1);
        // As fast as it has to be, for 100 s.
        assert_eq!(send(100_000, 1_000, second).await, Ok(()));
        // Slower, but the patience is enough.
        assert_eq!(send(9_000, 1_000, 2 * second).await, Ok(()));
        assert_eq!(
            send(100_000, 1_000, 2 * second).await,
            Err(ErrorKind::TimedOut)
        );
        // One byte now and then.
        assert_eq!(send(100, 1, second).await, Err(ErrorKind::TimedOut));
        assert_eq!(send(100, 1, 20 * second).await, Err(ErrorKind::TimedOut));
    }
}
