//! Serves an Axum router with every connection on an `arty` worker (ADR-0082).
//!
//! `axum::serve` spawns each connection with `tokio::spawn`, which would run
//! request handling on the passive Tokio reactor thread instead of `arty`
//! workers. [`serve_arty`] accepts through [`axum::serve::Listener`] (so plain
//! TCP and TLS listeners keep their accept and handshake behavior), spreads
//! connections across `arty` workers via [`crate::exec::spawn_balanced`], runs
//! HTTP/1.1 and HTTP/2 (including upgrades and HTTP/2 `CONNECT`) with
//! [`ArtyExecutor`], attaches [`ConnectInfo<Peer>`] and
//! [`ConnectInfo<SocketAddr>`] to every request, and drains in-flight
//! connections cleanly on [`Shutdown`].

use std::any::Any;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::{Arc, Weak};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::serve::Listener;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tower::ServiceExt as _;

use crate::exec::{ArtyExecutor, spawn_balanced};
use crate::{PanicGuard, Shutdown};

/// The remote peer IP address inserted as [`ConnectInfo<Peer>`] on every
/// request served by [`serve_arty`] and [`crate::serve_admin`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Peer(pub IpAddr);

/// Request extension for streams that cannot drain if their client stops reading.
#[derive(Clone)]
pub struct ConnectionDrain(Weak<()>);

impl ConnectionDrain {
    /// Holding the returned guard opts this connection into cancellation on
    /// shutdown, including any HTTP/2 streams sharing the socket.
    #[must_use]
    pub fn interruptible(&self) -> impl Send + 'static {
        self.0.upgrade()
    }
}

/// Sends small writes at once when `io` is a plain TCP connection. Otherwise a
/// reply in several small writes waits for the client's delayed acknowledgement,
/// about 40 ms on Linux. A failure only costs speed.
fn send_small_writes_at_once<T: 'static>(io: &T) {
    if let Some(stream) = (io as &dyn Any).downcast_ref::<TcpStream>() {
        let _ = stream.set_nodelay(true);
    }
}

/// Serves `router` on `listener` across `arty` workers until `shutdown` is
/// triggered and every in-flight connection has drained.
///
/// Sets `TCP_NODELAY` on the connections of a plain
/// [`TcpListener`](tokio::net::TcpListener). A listener that wraps the stream,
/// for example for TLS, sets it before the handshake.
///
/// A panic in a request stops the process. See [`serve_arty_guarded`].
pub async fn serve_arty<L>(listener: L, router: Router, shutdown: Shutdown)
where
    L: Listener<Addr = SocketAddr>,
{
    serve(listener, router, shutdown, None).await;
}

/// Like [`serve_arty`], but a panic in a request ends only that request.
///
/// It answers 500 with a short text if no answer has started, and otherwise cuts
/// the answer off. To answer in the product's own format, let the router call
/// [`PanicGuard::run`] and turn [`Panicked`](crate::Panicked) into a response.
/// Call [`set_request_id`](crate::set_request_id) once the ID is known.
///
/// Only use this if later requests don't depend on what a panicking one leaves
/// behind: a poisoned lock, a half-done change, or clean-up after an `await`.
pub async fn serve_arty_guarded<L>(
    listener: L,
    router: Router,
    shutdown: Shutdown,
    guard: PanicGuard,
) where
    L: Listener<Addr = SocketAddr>,
{
    serve(listener, router, shutdown, Some(guard)).await;
}

async fn serve<L>(mut listener: L, router: Router, shutdown: Shutdown, guard: Option<PanicGuard>)
where
    L: Listener<Addr = SocketAddr>,
{
    let (closed, open) = watch::channel(());
    loop {
        let (io, remote) = tokio::select! {
            accepted = listener.accept() => accepted,
            () = shutdown.wait() => break,
        };
        send_small_writes_at_once(&io);
        let peer = Peer(remote.ip());
        let streams = Arc::new(());
        let drain = ConnectionDrain(Arc::downgrade(&streams));
        let router = router
            .clone()
            .map_request(move |request: hyper::Request<Incoming>| {
                let mut request = request.map(Body::new);
                request.extensions_mut().insert(ConnectInfo(peer));
                request.extensions_mut().insert(ConnectInfo(remote));
                request.extensions_mut().insert(drain.clone());
                request
            });
        let (shutdown, open) = (shutdown.clone(), open.clone());
        let Some(guard) = guard.clone() else {
            let service = TowerToHyperService::new(router);
            drop(spawn_balanced(async move {
                connection(io, service, streams, shutdown).await;
                drop(open);
            }));
            continue;
        };
        let requests = guard.clone();
        let service = TowerToHyperService::new(tower::service_fn(move |request| {
            let (router, guard) = (router.clone(), requests.clone());
            async move { guard.respond(router.oneshot(request)).await }
        }));
        drop(spawn_balanced(async move {
            // Already reported, and the connection is closed by now.
            let _ = guard.run(connection(io, service, streams, shutdown)).await;
            drop(open);
        }));
    }
    drop(open);
    drop(listener);
    closed.closed().await;
}

async fn connection<IO, S>(io: IO, service: S, streams: Arc<()>, shutdown: Shutdown)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    S: hyper::service::Service<
            hyper::Request<Incoming>,
            Response = axum::response::Response,
            Error = Infallible,
            Future: Send + 'static,
        > + Send
        + 'static,
{
    let mut builder = Builder::new(ArtyExecutor);
    builder.http2().enable_connect_protocol();
    let mut connection = pin!(builder.serve_connection_with_upgrades(TokioIo::new(io), service));
    let mut stopping = pin!(shutdown.wait());
    let mut draining = false;
    loop {
        tokio::select! {
            _ = connection.as_mut() => break,
            () = &mut stopping, if !draining => {
                // A backpressured socket may never poll its response
                // body again. Cancel at the connection, not just the body.
                if Arc::strong_count(&streams) > 1 {
                    break;
                }
                draining = true;
                connection.as_mut().graceful_shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::{BootOptions, block_on_with};
    use crate::exec;
    use axum::routing::get;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn get_once(address: SocketAddr) -> std::io::Result<String> {
        let mut stream = tokio::net::TcpStream::connect(address).await?;
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await?;
        Ok(response
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or_default()
            .to_owned())
    }

    #[tokio::test]
    async fn plain_tcp_connections_get_nodelay() -> TestResult {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let _client = TcpStream::connect(listener.local_addr()?).await?;
        let (accepted, _) = listener.accept().await?;
        assert!(!accepted.nodelay()?);
        send_small_writes_at_once(&accepted);
        assert!(accepted.nodelay()?);
        Ok(())
    }

    /// A body whose second frame is ready only after the first one is flushed.
    #[cfg(target_os = "linux")]
    struct TwoWrites(u8);

    #[cfg(target_os = "linux")]
    impl hyper::body::Body for TwoWrites {
        type Data = axum::body::Bytes;
        type Error = std::convert::Infallible;

        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
            use std::task::Poll;
            self.0 += 1;
            let part = match self.0 {
                1 => "one,",
                2 => {
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                3 => "two;",
                _ => return Poll::Ready(None),
            };
            let part = axum::body::Bytes::from_static(part.as_bytes());
            Poll::Ready(Some(Ok(hyper::body::Frame::data(part))))
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "measures real socket latency, which host monotonic time measures"
    )]
    fn a_reply_in_two_small_writes_is_not_held_back() -> TestResult {
        use std::time::{Duration, Instant};

        let mut times = block_on_with(&BootOptions::new("nodelay-test"), |_| async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.ok()?;
            let address = listener.local_addr().ok()?;
            let router = Router::new().route("/", get(|| async { Body::new(TwoWrites(0)) }));
            let shutdown = Shutdown::new();
            let server = exec::spawn(serve_arty(listener, router, shutdown.clone()));
            let mut client = TcpStream::connect(address).await.ok()?;
            client.set_nodelay(true).ok()?;
            // The kernel acknowledges a new connection's first packets at once,
            // so keep one connection busy and look at the typical request.
            let mut times = Vec::new();
            for _ in 0..41 {
                let started = Instant::now();
                let request = b"GET / HTTP/1.1\r\nHost: test\r\n\r\n";
                client.write_all(request).await.ok()?;
                let mut reply = Vec::new();
                while !reply.ends_with(b"0\r\n\r\n") {
                    if client.read_buf(&mut reply).await.ok()? == 0 {
                        return None;
                    }
                }
                times.push(started.elapsed());
            }
            drop(client);
            shutdown.trigger();
            server.await.ok()?;
            Some(times)
        })
        .map_err(|error| error.to_string())?
        .ok_or("two-write test failed")?;
        times.sort_unstable();
        let typical = times[times.len() / 2];
        assert!(typical < Duration::from_millis(20), "{typical:?} per reply");
        Ok(())
    }

    #[test]
    fn requests_run_on_arty_workers_with_peer_connect_info_and_shutdown_drains() -> TestResult {
        let options = BootOptions::new("serve-test");
        let bodies = block_on_with(&options, |_| async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.ok()?;
            let address = listener.local_addr().ok()?;
            let router = Router::new().route(
                "/",
                get(
                    |ConnectInfo(Peer(ip)): ConnectInfo<Peer>,
                     ConnectInfo(addr): ConnectInfo<SocketAddr>| async move {
                        let thread = std::thread::current();
                        format!("{} {ip} {}", thread.name().unwrap_or_default(), addr.ip())
                    },
                ),
            );
            let shutdown = Shutdown::new();
            let server = exec::spawn(serve_arty(listener, router, shutdown.clone()));
            let mut bodies = Vec::new();
            for _ in 0..4 {
                bodies.push(get_once(address).await.ok()?);
            }
            shutdown.trigger();
            server.await.ok()?;
            if tokio::net::TcpStream::connect(address).await.is_ok() {
                return None;
            }
            Some(bodies)
        })
        .map_err(|error| error.to_string())?
        .ok_or("serve_arty test failed")?;

        assert_eq!(bodies.len(), 4);
        for body in &bodies {
            let mut parts = body.split_whitespace();
            let thread = parts.next().ok_or("missing thread name")?;
            let peer_ip = parts.next().ok_or("missing peer ip")?;
            let socket_ip = parts.next().ok_or("missing socket ip")?;
            assert!(thread.starts_with("serve-test-async-"), "{body}");
            assert_eq!(peer_ip, "127.0.0.1");
            assert_eq!(socket_ip, "127.0.0.1");
        }
        Ok(())
    }
}
