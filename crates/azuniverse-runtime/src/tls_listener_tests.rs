use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{PrivateKeyDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore, ServerConfig};

use super::*;
use crate::{Shutdown, serve_arty};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn tls() -> TestResult<(TlsAcceptor, TlsConnector)> {
    let issued = rcgen::generate_simple_self_signed(["localhost".to_owned()])?;
    let certificate = issued.cert.der().clone();
    let key = PrivateKeyDer::try_from(issued.signing_key.serialize_der())?;
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let server = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key)?;
    let mut roots = RootCertStore::empty();
    roots.add(certificate)?;
    let client = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok((
        TlsAcceptor::from(Arc::new(server)),
        TlsConnector::from(Arc::new(client)),
    ))
}

struct Server {
    address: SocketAddr,
    connector: TlsConnector,
    shutdown: Shutdown,
    task: JoinHandle<()>,
}

impl Server {
    async fn start(limits: Limits) -> TestResult<Self> {
        let (acceptor, connector) = tls()?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let listener = TlsListener::with_limits(tcp, acceptor, limits);
        let address = listener.local_addr()?;
        let router = Router::new().route("/", get(|| async { "hello" }));
        let shutdown = Shutdown::new();
        let task = tokio::spawn(serve_arty(listener, router, shutdown.clone()));
        Ok(Self {
            address,
            connector,
            shutdown,
            task,
        })
    }

    /// Clients that connect and send nothing.
    async fn silent(&self, count: usize) -> TestResult<Vec<TcpStream>> {
        let mut clients = Vec::with_capacity(count);
        for _ in 0..count {
            clients.push(TcpStream::connect(self.address).await?);
        }
        Ok(clients)
    }

    async fn stop(self) -> TestResult {
        self.shutdown.trigger();
        Ok(timeout(Duration::from_secs(5), self.task).await??)
    }
}

/// How long a request takes, or an error if it takes far too long.
#[expect(
    clippy::disallowed_methods,
    reason = "measures a real TLS handshake on Tokio's timer clock, as the listener does"
)]
async fn request(address: SocketAddr, connector: TlsConnector) -> TestResult<Duration> {
    let started = Instant::now();
    timeout(Duration::from_secs(20), exchange(address, connector)).await??;
    Ok(started.elapsed())
}

async fn exchange(address: SocketAddr, connector: TlsConnector) -> TestResult {
    let tcp = TcpStream::connect(address).await?;
    let mut stream = connector
        .connect(ServerName::try_from("localhost")?, tcp)
        .await?;
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await?;
    assert!(reply.ends_with("hello"), "{reply}");
    Ok(())
}

/// Waits until the server has closed `client`.
async fn closed(mut client: TcpStream) -> TestResult {
    let read = timeout(Duration::from_secs(8), client.read(&mut [0; 1])).await?;
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_client_does_not_delay_the_next_one() -> TestResult {
    let server = Server::start(LIMITS).await?;
    let _silent = server.silent(1).await?;
    let took = request(server.address, server.connector.clone()).await?;
    println!("RESULT one silent client: next request took {took:?}");
    assert!(took < Duration::from_secs(3), "{took:?}");
    server.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn hundreds_of_silent_clients_do_not_keep_a_new_one_out() -> TestResult {
    // One process holds both ends here, and macOS allows it few descriptors.
    let count = if cfg!(target_os = "macos") { 60 } else { 300 };
    let server = Server::start(LIMITS).await?;
    let _silent = server.silent(count).await?;
    for turn in 1..=3 {
        let took = request(server.address, server.connector.clone()).await?;
        println!("RESULT {count} silent clients: request {turn} took {took:?}");
        assert!(took < Duration::from_secs(8), "{took:?}");
    }
    server.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_burst_over_the_limit_is_answered_completely() -> TestResult {
    let limits = Limits {
        handshakes: 4,
        ..LIMITS
    };
    let server = Server::start(limits).await?;
    let mut clients = JoinSet::new();
    for _ in 0..80 {
        clients.spawn(request(server.address, server.connector.clone()));
    }
    while let Some(client) = clients.join_next().await {
        client??;
    }
    server.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_clients_are_closed_after_the_timeout() -> TestResult {
    let limits = Limits {
        timeout: Duration::from_millis(300),
        ..LIMITS
    };
    let server = Server::start(limits).await?;
    for client in server.silent(20).await? {
        closed(client).await?;
    }
    request(server.address, server.connector.clone()).await?;
    server.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_ends_waiting_handshakes() -> TestResult {
    let server = Server::start(LIMITS).await?;
    let silent = server.silent(20).await?;
    // Answered only after the silent clients were accepted.
    request(server.address, server.connector.clone()).await?;
    server.stop().await?;
    for client in silent {
        closed(client).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_get_nodelay() -> TestResult {
    let (acceptor, connector) = tls()?;
    let mut listener = TlsListener::new(TcpListener::bind("127.0.0.1:0").await?, acceptor);
    let address = listener.local_addr()?;
    let client = tokio::spawn(async move {
        let tcp = TcpStream::connect(address).await?;
        connector
            .connect(ServerName::try_from("localhost")?, tcp)
            .await?;
        TestResult::Ok(())
    });
    let (stream, _) = listener.next().await;
    assert!(stream.get_ref().get_ref().0.nodelay()?);
    client.await?
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_connection_tells_the_client_it_ended() -> TestResult {
    let (acceptor, connector) = tls()?;
    let mut listener = TlsListener::new(TcpListener::bind("127.0.0.1:0").await?, acceptor);
    let address = listener.local_addr()?;
    let client = tokio::spawn(async move {
        let tcp = TcpStream::connect(address).await?;
        let mut stream = connector
            .connect(ServerName::try_from("localhost")?, tcp)
            .await?;
        let mut received = String::new();
        stream.read_to_string(&mut received).await?;
        TestResult::Ok(received)
    });
    let (mut stream, _) = listener.next().await;
    stream.write_all(b"last words").await?;
    drop(stream);
    assert_eq!(client.await??, "last words");
    Ok(())
}
