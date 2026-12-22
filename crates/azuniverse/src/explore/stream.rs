//! One HTTP/1 connection per transfer. Hyper polls each body only when its
//! consumer has room; neither uploads nor downloads need a staging buffer.
use std::{
    io,
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{body::Body, extract::Request, response::Response};
use azuniverse_runtime::exec;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpStream, lookup_host},
    time::{Instant, Sleep, sleep, timeout},
};
use tokio_rustls::TlsConnector;

use crate::client::{self, ClientError};

const IDLE: Duration = Duration::from_secs(30);

pub(super) async fn send(
    tls: bool,
    authority: &str,
    ca: PathBuf,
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
    let tcp = timeout(IDLE, TcpStream::connect(address))
        .await
        .map_err(io::Error::other)??;
    if !tls {
        return transfer(tcp, request).await;
    }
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
    request: Request,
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
    drop(exec::spawn(connection));
    sender
        .send_request(request)
        .await
        .map(|response| response.map(Body::new))
        .map_err(|_| ClientError::Malformed)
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
            self.timer.as_mut().reset(Instant::now() + IDLE);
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
