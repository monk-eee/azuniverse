//! One HTTP/1 connection per transfer. Hyper polls each body only when its
//! consumer has room; neither uploads nor downloads need a staging buffer.
use std::{
    io,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    body::{Body, HttpBody as _},
    extract::Request,
    response::Response,
};
use azuniverse_runtime::exec;
use futures_util::{StreamExt as _, stream::poll_fn};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpStream, lookup_host},
    time::{Instant, Sleep, sleep, timeout},
};
use tokio_rustls::TlsConnector;

use crate::{
    client::{self, ClientError},
    host::HostState,
};

const IDLE: Duration = Duration::from_secs(30);

pub(super) async fn send(
    tls: bool,
    authority: &str,
    host: &HostState,
    request: Request,
) -> Result<Response, ClientError> {
    let target = if client::has_port(authority) {
        authority.to_owned()
    } else {
        format!("{authority}:{}", if tls { 443 } else { 80 })
    };
    let address = timeout(IDLE, lookup_host(target))
        .await
        .map_err(io::Error::other)??
        .find(|addr| addr.ip().is_loopback())
        .ok_or(ClientError::NonLoopback)?;
    // Discovery names and loopback addresses can alias the host's own sockets.
    if host.listener_ports.contains(&address.port()) {
        return Err(ClientError::HostListener);
    }
    let tcp = timeout(IDLE, TcpStream::connect(address))
        .await
        .map_err(io::Error::other)??;
    if !tls {
        return transfer(tcp, request).await;
    }
    let ca = PathBuf::from(&host.ca_bundle);
    let config = exec::spawn_blocking(move || client::build_tls_client_config(Some(&ca)))
        .await
        .map_err(io::Error::other)??;
    let name = ServerName::try_from(client::strip_port_for_sni(authority).to_owned())
        .map_err(|_| ClientError::InvalidUrl)?;
    let connector = TlsConnector::from(Arc::new(config));
    let stream = timeout(IDLE, connector.connect(name, tcp))
        .await
        .map_err(io::Error::other)??;
    transfer(stream, request).await
}

async fn transfer<T: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    socket: T,
    mut request: Request,
) -> Result<Response, ClientError> {
    let io = TokioIo::new(IdleIo {
        socket,
        timer: Box::pin(sleep(IDLE)),
    });
    let (mut sender, connection) = http1::Builder::new()
        // Let body reads grow independently of the untrusted response head.
        .max_buf_size(128 * 1024)
        .max_header_size(client::MAX_HEAD_BYTES)
        .handshake(io)
        .await
        .map_err(|_| ClientError::Malformed)?;
    let (hold, cancelled) = tokio::sync::oneshot::channel::<()>();
    drop(exec::spawn(async move {
        tokio::select! {
            _ = connection => {}
            _ = cancelled => {}
        }
    }));
    // Azuifer can reject Content-Length without reading a single byte.
    // Avoid racing that reply with a write to an already closed socket.
    let mut ready = request
        .headers()
        .contains_key(hyper::header::EXPECT)
        .then(|| {
            let notify = Arc::new(tokio::sync::Notify::new());
            let signal = notify.clone();
            hyper::ext::on_informational(&mut request, move |response| {
                if response.status() == hyper::StatusCode::CONTINUE {
                    signal.notify_one();
                }
            });
            // As in curl, allow one second for older servers that ignore Expect.
            Box::pin(timeout(Duration::from_secs(1), notify.notified_owned()))
        });
    let (parts, body) = request.into_parts();
    // Hyper can stop polling a rejected upload as soon as it receives a
    // response. Keep the unread stream available without buffering chunks.
    let upload =
        (!body.is_end_stream()).then(|| Arc::new(Mutex::new(Some(body.into_data_stream()))));
    let outgoing = upload.clone().map_or_else(Body::empty, |stream| {
        Body::from_stream(poll_fn(move |cx| {
            if let Some(wait) = &mut ready {
                if wait.as_mut().poll(cx).is_pending() {
                    return Poll::Pending;
                }
                ready = None;
            }
            stream
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_mut()
                .map_or(Poll::Pending, |body| body.poll_next_unpin(cx))
        }))
    });
    let reply = sender
        .send_request(Request::from_parts(parts, outgoing))
        .await;
    if !reply
        .as_ref()
        .is_ok_and(|response| response.status().is_success())
        && let Some(stream) = upload
    {
        // Closing the browser socket with outstanding request bytes resets
        // the connection and hides the service's error behind "Failed to fetch".
        // Leave the outbound body pending, not EOF: an early EOF violates
        // Content-Length and Hyper discards a delayed response body.
        let remaining = stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut remaining) = remaining {
            while let Ok(Some(Ok(_))) = timeout(IDLE, remaining.next()).await {}
        }
    }
    let response = reply.map_err(|_| ClientError::Malformed)?;
    Ok(response.map(|body| {
        Body::from_stream(Body::new(body).into_data_stream().map(move |chunk| {
            let _keep_alive = &hold;
            chunk
        }))
    }))
}

// A slow upload may be writing for minutes before the first response byte.
// Progress in either direction restarts the same idle timer.
struct IdleIo<T> {
    socket: T,
    timer: Pin<Box<Sleep>>,
}

impl<T> IdleIo<T> {
    fn progress<R>(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<R>>,
    ) -> Poll<io::Result<R>> {
        if result.is_ready() {
            #[expect(
                clippy::disallowed_methods,
                reason = "the socket idle timeout runs on Tokio's timer clock, which tests pause"
            )]
            let deadline = Instant::now() + IDLE;
            self.timer.as_mut().reset(deadline);
        } else if self.timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        result
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for IdleIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.socket).poll_read(cx, buf);
        self.progress(cx, result)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for IdleIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.socket).poll_write(cx, buf);
        self.progress(cx, result)
    }

    fn is_write_vectored(&self) -> bool {
        self.socket.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.socket).poll_write_vectored(cx, bufs);
        self.progress(cx, result)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.socket).poll_flush(cx);
        if result.is_pending() {
            self.progress(cx, result)
        } else {
            result
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt as _;

    #[tokio::test(start_paused = true)]
    #[expect(
        clippy::disallowed_methods,
        reason = "reads Tokio's paused clock, the one the idle timer runs on"
    )]
    async fn stalled_transfer_expires_without_wall_clock_sleep() {
        let (socket, _peer) = tokio::io::duplex(8);
        let start = Instant::now();
        let mut io = IdleIo {
            socket,
            timer: Box::pin(sleep(IDLE)),
        };
        assert!(
            io.read_u8()
                .await
                .is_err_and(|err| err.kind() == io::ErrorKind::TimedOut)
        );
        assert!(start.elapsed() >= IDLE);
    }
}
