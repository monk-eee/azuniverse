#![allow(clippy::unwrap_used)]

use std::{net::SocketAddr, sync::Arc, time::Duration};

use azuniverse_http::{GetError, GetPolicy, Refresh, Uri, client, pinned_client};
use futures_util::future::join_all;
use http::StatusCode;
use tick::Clock;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
    time::timeout,
};

const CONNECT: Duration = Duration::from_secs(2);
const BUDGET: Duration = Duration::from_secs(5);

async fn server(responses: &[&'static str]) -> (SocketAddr, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let responses = responses.to_vec();
    let task = tokio::spawn(async move {
        timeout(BUDGET, async move {
            let mut requests = Vec::new();
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") && request.len() < 4096 {
                    request.push(socket.read_u8().await.unwrap());
                }
                requests.push(String::from_utf8(request).unwrap());
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
            requests
        })
        .await
        .unwrap()
    });
    (addr, task)
}

/// Timers for retries against a real loopback socket, which answers in host time.
#[expect(
    clippy::disallowed_methods,
    reason = "loopback tests drive real sockets, so retry timers run on host time"
)]
fn host_timers() -> Clock {
    Clock::new_tokio()
}

fn policy() -> GetPolicy {
    GetPolicy::new(8, CONNECT, BUDGET)
        .unwrap()
        .with_retries(2, Duration::from_millis(1))
        .unwrap()
}

fn local_uri(addr: SocketAddr) -> Uri {
    Uri::try_from(format!("http://{addr}/probe").as_str()).unwrap()
}

const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

#[tokio::test]
async fn transient_503_retries_but_permanent_404_and_redirect_do_not() {
    let clock = host_timers();
    let client = client(&clock, CONNECT).unwrap();
    let (addr, received) = server(&[
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        OK,
    ])
    .await;
    assert_eq!(
        policy()
            .get(&client, local_uri(addr), &clock)
            .await
            .unwrap(),
        b"ok"
    );
    assert_eq!(received.await.unwrap().len(), 2);

    for (status, response) in [
        (
            StatusCode::NOT_FOUND,
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ),
        (
            StatusCode::FOUND,
            "HTTP/1.1 302 Found\r\nLocation: /must-not-follow\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ),
    ] {
        let (addr, received) = server(&[response]).await;
        assert!(
            matches!(policy().get(&client, local_uri(addr), &clock).await, Err(GetError::Status(actual)) if actual == status)
        );
        assert_eq!(received.await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn pinned_dial_preserves_authority_and_streaming_read_enforces_the_cap() {
    let clock = host_timers();
    let (addr, received) = server(&[OK]).await;
    let client = pinned_client(&clock, addr, CONNECT).unwrap();
    let uri = Uri::try_from("http://unresolvable.invalid:8443/probe").unwrap();
    assert_eq!(policy().get(&client, uri, &clock).await.unwrap(), b"ok");
    assert!(
        received.await.unwrap()[0]
            .to_ascii_lowercase()
            .contains("\r\nhost: unresolvable.invalid:8443\r\n")
    );

    let (addr, received) = server(&[
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\n1234\r\n5\r\n56789\r\n0\r\n\r\n",
    ]).await;
    let client = pinned_client(&clock, addr, CONNECT).unwrap();
    assert!(matches!(
        policy().get(&client, local_uri(addr), &clock).await,
        Err(GetError::TooLarge)
    ));
    received.await.unwrap();
}

#[tokio::test]
async fn sixteen_concurrent_refreshes_share_one_loopback_request_without_caching() {
    let clock = host_timers();
    let client = client(&clock, CONNECT).unwrap();
    let (addr, received) = server(&[OK, OK]).await;
    let refresh = Refresh::<(), Result<Vec<u8>, Arc<GetError>>>::new();
    let policy = policy();
    let get = || async {
        policy
            .get(&client, local_uri(addr), &clock)
            .await
            .map_err(Arc::new)
    };
    let results = join_all((0..16).map(|_| refresh.execute(&(), get))).await;
    assert!(
        results
            .into_iter()
            .all(|result| result.unwrap().unwrap() == b"ok")
    );
    assert_eq!(refresh.execute(&(), get).await.unwrap().unwrap(), b"ok");
    assert_eq!(received.await.unwrap().len(), 2);
}

#[test]
fn exponential_backoff_validates_bounds_and_records_cap() {
    let base = GetPolicy::new(1024, Duration::from_secs(3), Duration::from_secs(10)).unwrap();
    assert!(matches!(
        base.clone()
            .with_exponential_backoff(2, Duration::ZERO, Duration::from_secs(1)),
        Err(GetError::InvalidPolicy)
    ));
    assert!(matches!(
        base.clone()
            .with_exponential_backoff(2, Duration::from_secs(2), Duration::from_secs(1)),
        Err(GetError::InvalidPolicy)
    ));
    assert!(matches!(
        base.clone().with_exponential_backoff(
            2,
            Duration::from_millis(100),
            Duration::from_secs(11)
        ),
        Err(GetError::InvalidPolicy)
    ));
    assert!(matches!(
        base.clone().with_exponential_backoff(
            11,
            Duration::from_millis(100),
            Duration::from_secs(1)
        ),
        Err(GetError::InvalidPolicy)
    ));

    let configured = base
        .with_exponential_backoff(2, Duration::from_millis(100), Duration::from_secs(1))
        .unwrap();
    assert_eq!(configured.retries(), 2);
    assert_eq!(configured.retry_base_delay(), Duration::from_millis(100));
    assert_eq!(configured.retry_max_delay(), Duration::from_secs(1));
}

#[tokio::test]
async fn exponential_backoff_retries_transient_failures_within_budget() {
    let clock = host_timers();
    let client = client(&clock, CONNECT).unwrap();
    let (addr, received) = server(&[
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        OK,
    ])
    .await;
    let backoff = GetPolicy::new(8, CONNECT, BUDGET)
        .unwrap()
        .with_exponential_backoff(2, Duration::from_millis(10), Duration::from_millis(50))
        .unwrap();
    assert_eq!(
        backoff.get(&client, local_uri(addr), &clock).await.unwrap(),
        b"ok"
    );
    assert_eq!(received.await.unwrap().len(), 3);
}
