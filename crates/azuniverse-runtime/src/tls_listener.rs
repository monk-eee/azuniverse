//! A TLS listener whose handshakes don't hold each other up. The one-task-per-handshake
//! design comes from Azuifer's `tls.rs` (`MIT OR Apache-2.0`).

use std::collections::VecDeque;
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tracing::warn;

use crate::exec::spawn_balanced;

const LIMITS: Limits = Limits {
    // Each handshake holds a socket. macOS gives a process 256 descriptors by default,
    // so this leaves half of them for open connections and the store.
    handshakes: 128,
    timeout: Duration::from_secs(10),
    // A handshake on this machine takes milliseconds. This allows for a very busy one.
    grace: Duration::from_secs(1),
};

#[derive(Clone, Copy)]
struct Limits {
    /// How many handshakes may be in progress.
    handshakes: usize,
    /// How long one handshake may take.
    timeout: Duration,
    /// How long a handshake is safe from being dropped for a newer client.
    grace: Duration,
}

type Finished = Option<(TlsConnection, SocketAddr)>;

struct Handshake {
    since: Instant,
    /// Dropping this ends the handshake. It is closed once the handshake has ended.
    stop: oneshot::Sender<Infallible>,
}

/// Terminates TLS for [`serve_arty`](crate::serve_arty) or for a product's own accept loop.
///
/// Each handshake runs in its own task, so a client that connects and sends nothing
/// delays nobody else. A handshake may take 10 seconds, and at most 128 run at once.
/// When that many are waiting, the oldest is dropped after its first second to let a new
/// client in. Dropping the listener ends the handshakes that are still waiting.
///
/// Sets `TCP_NODELAY` on every connection.
pub struct TlsListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
    limits: Limits,
    /// Oldest first.
    handshakes: VecDeque<Handshake>,
    finished: mpsc::Sender<Finished>,
    ready: mpsc::Receiver<Finished>,
}

impl TlsListener {
    /// Terminates TLS with `acceptor` for connections to `tcp`.
    #[must_use]
    pub fn new(tcp: TcpListener, acceptor: TlsAcceptor) -> Self {
        Self::with_limits(tcp, acceptor, LIMITS)
    }

    fn with_limits(tcp: TcpListener, acceptor: TlsAcceptor, limits: Limits) -> Self {
        let (finished, ready) = mpsc::channel(limits.handshakes);
        Self {
            tcp,
            acceptor,
            limits,
            handshakes: VecDeque::new(),
            finished,
            ready,
        }
    }

    /// The address clients connect to.
    ///
    /// # Errors
    ///
    /// Returns the I/O error if the address cannot be read.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }

    /// Waits for the next connection whose handshake succeeded. Failed handshakes are
    /// logged and skipped. Handshakes only start while this is being awaited, and
    /// cancelling it loses no connection.
    pub async fn next(&mut self) -> (TlsConnection, SocketAddr) {
        loop {
            if self.handshakes.len() >= self.limits.handshakes {
                self.handshakes
                    .retain(|handshake| !handshake.stop.is_closed());
            }
            let full = self.handshakes.len() >= self.limits.handshakes;
            let eviction = self
                .handshakes
                .front()
                .filter(|_| full)
                .map(|oldest| oldest.since + self.limits.grace);
            tokio::select! {
                biased;
                finished = self.ready.recv() => {
                    if let Some(Some(connection)) = finished {
                        return connection;
                    }
                }
                () = async {
                    if let Some(deadline) = eviction {
                        sleep_until(deadline).await;
                    }
                }, if eviction.is_some() => {
                    self.handshakes.pop_front();
                }
                accepted = self.tcp.accept(), if !full => match accepted {
                    Ok((stream, peer)) => self.start(stream, peer),
                    Err(error) => {
                        warn!(%error, "could not accept a TLS connection");
                        sleep(Duration::from_millis(50)).await;
                    }
                },
            }
        }
    }

    fn start(&mut self, stream: TcpStream, peer: SocketAddr) {
        // A failure only costs speed.
        let _ = stream.set_nodelay(true);
        let (stop, mut stopped) = oneshot::channel();
        #[expect(
            clippy::disallowed_methods,
            reason = "the handshake grace deadline must use the same Tokio clock as sleep_until"
        )]
        let since = Instant::now();
        self.handshakes.push_back(Handshake { since, stop });
        let (acceptor, finished, limit) = (
            self.acceptor.clone(),
            self.finished.clone(),
            self.limits.timeout,
        );
        drop(spawn_balanced(async move {
            let result = tokio::select! {
                _ = &mut stopped => None,
                result = timeout(limit, acceptor.accept(stream)) => match result {
                    Ok(Ok(stream)) => Some((TlsConnection(stream), peer)),
                    Ok(Err(error)) => {
                        warn!(%peer, %error, "TLS handshake failed");
                        None
                    }
                    Err(_) => {
                        warn!(%peer, "TLS handshake timed out");
                        None
                    }
                },
            };
            // No longer counts. Do this first: the listener looks when the result arrives.
            drop(stopped);
            // Reported even when it failed, so a full listener accepts again.
            let _ = finished.send(result).await;
        }));
    }
}

/// A connection from [`TlsListener`].
///
/// Dropping it tells the client that the connection ended, unless it was already shut
/// down. Otherwise a protocol that just drops its stream, such as a WebSocket, would look
/// cut off to the client. As with plain TCP, a client must therefore use the protocol's own
/// length or end marker to notice a reply that stopped halfway.
pub struct TlsConnection(TlsStream<TcpStream>);

impl TlsConnection {
    /// The underlying connection and TLS session.
    pub fn get_ref(&self) -> &TlsStream<TcpStream> {
        &self.0
    }
}

impl Drop for TlsConnection {
    fn drop(&mut self) {
        let (tcp, session) = self.0.get_mut();
        session.send_close_notify();
        // Never waits. A client that isn't reading only misses the notice.
        while session.wants_write()
            && session
                .write_tls(&mut WriteNow(tcp))
                .is_ok_and(|written| written > 0)
        {}
    }
}

struct WriteNow<'a>(&'a TcpStream);

impl io::Write for WriteNow<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.try_write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl AsyncRead for TlsConnection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buffer)
    }
}

impl AsyncWrite for TlsConnection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, bytes)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        slices: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write_vectored(cx, slices)
    }

    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[cfg(feature = "axum")]
impl axum::serve::Listener for TlsListener {
    type Io = TlsConnection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        self.next().await
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        TlsListener::local_addr(self)
    }
}

#[cfg(all(test, feature = "axum"))]
#[path = "tls_listener_tests.rs"]
mod tests;
