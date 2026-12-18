//! Adapted from Azuifer's `azuifer-core/src/http_client.rs` at `50c873c`.

use std::{
    io,
    net::SocketAddr,
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyspawn::Spawner;
use bytesbuf::mem::{GlobalPool, OpaqueMemory};
use fetch::custom::{CustomDeps, Isolation, create_builder};
use fetch_hyper::HyperTransportBuilder;
use fetch_tls::TlsBackend;
use http::uri::Scheme;
use hyper_util::rt::TokioIo;
use recoverable::RecoveryInfo;
use templated_uri::BaseUri;
use tick::Clock;
use tokio::{net::TcpStream, time::timeout};

use crate::{HttpClient, HttpError};

#[derive(Clone, Copy, Debug)]
struct TcpConnector {
    pinned: Option<SocketAddr>,
    timeout: Duration,
}

impl layered::Service<BaseUri> for TcpConnector {
    type Out = http_extensions::Result<TokioIo<TcpStream>>;

    async fn execute(&self, input: BaseUri) -> Self::Out {
        let scheme = input.origin().scheme();
        if scheme != &Scheme::HTTP && scheme != &Scheme::HTTPS {
            return Err(HttpError::other(
                "unsupported URI scheme",
                RecoveryInfo::never(),
                "scheme_not_allowed",
            ));
        }
        let dial = async {
            if let Some(addr) = self.pinned {
                TcpStream::connect(addr).await
            } else {
                let host = input.host().trim_matches(['[', ']']);
                let port = input.try_effective_port().map_err(io::Error::other)?;
                TcpStream::connect((host, port)).await
            }
        };
        let stream = timeout(self.timeout, dial)
            .await
            .map_err(|_| HttpError::timeout(self.timeout))?
            .map_err(HttpError::from)?;
        stream.set_nodelay(true).map_err(HttpError::from)?;
        Ok(TokioIo::new(stream))
    }
}

fn native_roots() -> &'static rustls::RootCertStore {
    static ROOTS: OnceLock<rustls::RootCertStore> = OnceLock::new();
    ROOTS.get_or_init(|| {
        let loaded = rustls_native_certs::load_native_certs();
        let mut roots = rustls::RootCertStore::empty();
        let (_, rejected) = roots.add_parsable_certificates(loaded.certs);
        if !loaded.errors.is_empty() || rejected != 0 || roots.is_empty() {
            tracing::warn!(
                load_errors = loaded.errors.len(),
                rejected,
                usable = roots.len(),
                "native trust roots could not all be loaded"
            );
        }
        roots
    })
}

fn with_connector(clock: &Clock, connector: TcpConnector) -> Result<HttpClient, rustls::Error> {
    #[allow(deprecated)] // Azuniverse uses a ring-only TLS policy without aws-lc-rs.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(native_roots().clone())
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    let deps = CustomDeps {
        clock: clock.clone(),
        memory: OpaqueMemory::new(GlobalPool::new()),
        sink: observed::Sink::noop(),
        extras: (),
    };
    Ok(create_builder(
        "tokio",
        "hyper",
        move |cx| {
            HyperTransportBuilder::new(
                connector,
                Spawner::new_tokio(None),
                cx.clock,
                cx.body_builder,
                cx.options,
                cx.sink,
            )
            .pool_index(cx.pool_index)
            .build(TlsBackend::from(tls.clone()))
        },
        Isolation::Shared,
        deps,
    )
    .insecure_allow_http()
    .minimal_pipeline()
    .build())
}

/// Builds a DNS-dialing client with native trust roots, no proxy and no redirects.
/// Construct at startup; the first call reads the operating system trust store.
pub fn client(clock: &Clock, connect_timeout: Duration) -> Result<HttpClient, rustls::Error> {
    with_connector(
        clock,
        TcpConnector {
            pinned: None,
            timeout: connect_timeout,
        },
    )
}

/// Dials only `addr` while retaining the URI's HTTP Host and TLS server name.
/// Validate the address and URI before constructing this client; it performs no SSRF policy checks.
pub fn pinned_client(
    clock: &Clock,
    addr: SocketAddr,
    connect_timeout: Duration,
) -> Result<HttpClient, rustls::Error> {
    with_connector(
        clock,
        TcpConnector {
            pinned: Some(addr),
            timeout: connect_timeout,
        },
    )
}
