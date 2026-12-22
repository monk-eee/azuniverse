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
use tokio::sync::watch;
use tower::ServiceExt as _;

use crate::Shutdown;
use crate::exec::{ArtyExecutor, spawn_balanced};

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

/// Serves `router` on `listener` across `arty` workers until `shutdown` is
/// triggered and every in-flight connection has drained.
pub async fn serve_arty<L>(mut listener: L, router: Router, shutdown: Shutdown)
where
    L: Listener<Addr = SocketAddr>,
{
    let (closed, open) = watch::channel(());
    loop {
        let (io, remote) = tokio::select! {
            accepted = listener.accept() => accepted,
            () = shutdown.wait() => break,
        };
        let peer = Peer(remote.ip());
        let streams = Arc::new(());
        let drain = ConnectionDrain(Arc::downgrade(&streams));
        let service = TowerToHyperService::new(router.clone().map_request(
            move |request: hyper::Request<Incoming>| {
                let mut request = request.map(Body::new);
                request.extensions_mut().insert(ConnectInfo(peer));
                request.extensions_mut().insert(ConnectInfo(remote));
                request.extensions_mut().insert(drain.clone());
                request
            },
        ));
        let (shutdown, open) = (shutdown.clone(), open.clone());
        drop(spawn_balanced(async move {
            let mut builder = Builder::new(ArtyExecutor);
            builder.http2().enable_connect_protocol();
            let mut connection =
                pin!(builder.serve_connection_with_upgrades(TokioIo::new(io), service));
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
            drop(open);
        }));
    }
    drop(open);
    drop(listener);
    closed.closed().await;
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
