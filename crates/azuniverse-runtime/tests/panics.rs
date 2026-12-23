//! A panic in guarded work ends one request; any other panic ends the process.

use std::convert::Infallible;
use std::error::Error;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Path;
use axum::routing::get;
use azuniverse_runtime::boot::{BootOptions, block_on_with};
use azuniverse_runtime::health::{HealthProbe as _, HealthStatus};
use azuniverse_runtime::{
    CaughtPanic, PanicGuard, Panicked, Shutdown, exec, serve_arty, serve_arty_guarded,
    set_request_id,
};

type TestResult = Result<(), Box<dyn Error>>;
type Reports = Arc<Mutex<Vec<CaughtPanic>>>;

/// The first part of an answer, a moment to send it, and then a panic.
struct BreaksOff(u8);

impl hyper::body::Body for BreaksOff {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Infallible>>> {
        self.0 += 1;
        match self.0 {
            1 => {
                let part = Bytes::from_static(b"the first part");
                Poll::Ready(Some(Ok(hyper::body::Frame::data(part))))
            }
            2 => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            _ => panic!("halfway"),
        }
    }
}

fn router() -> Router {
    Router::new()
        .route("/", get(|| async { "fine" }))
        .route(
            "/panic/{id}",
            get(|Path(id): Path<String>| async move {
                set_request_id(id.clone());
                tokio::task::yield_now().await;
                panic!("the secret is {id}");
            }),
        )
        .route(
            "/body",
            get(|| async {
                set_request_id("body");
                Body::new(BreaksOff(0))
            }),
        )
        .route(
            "/blocking",
            get(|| async {
                set_request_id("blocking");
                let work = exec::spawn_blocking(|| panic!("in blocking work"));
                match work.await {
                    Ok(()) => "worked",
                    Err(error) if error.is_panic() => "handled",
                    Err(_) => "stopped",
                }
            }),
        )
}

fn guard() -> (PanicGuard, Reports) {
    let reports = Reports::default();
    let log = Arc::clone(&reports);
    let guard = PanicGuard::new(move |panic| {
        log.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(panic.clone());
    });
    (guard, reports)
}

struct Client(TcpStream);

impl Client {
    fn new(address: SocketAddr) -> std::io::Result<Self> {
        let stream = TcpStream::connect(address)?;
        stream.set_read_timeout(Some(Duration::from_secs(20)))?;
        Ok(Self(stream))
    }

    /// Everything until the answer is complete or the connection ends.
    fn get(&mut self, path: &str) -> std::io::Result<String> {
        let request = format!("GET {path} HTTP/1.1\r\nhost: localhost\r\n\r\n");
        self.0.write_all(request.as_bytes())?;
        let mut answer = String::new();
        let mut buffer = [0; 1024];
        loop {
            let read = match self.0.read(&mut buffer) {
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => 0,
                Err(error) => {
                    let text = format!("{path}: {error} after {answer:?}");
                    return Err(std::io::Error::other(text));
                }
            };
            answer.push_str(&String::from_utf8_lossy(&buffer[..read]));
            let complete = answer.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                head.lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .is_some_and(|length| length.parse() == Ok(body.len()))
            });
            if read == 0 || complete {
                return Ok(answer);
            }
        }
    }
}

/// Serves until `test` ends, and fails if the runtime didn't last that long.
fn serve(
    guard: Option<PanicGuard>,
    test: impl FnOnce(SocketAddr) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    block_on_with(&BootOptions::new("panics"), |_| async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|error| error.to_string())?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        let shutdown = Shutdown::new();
        let stop = shutdown.clone();
        let server = exec::spawn(async move {
            match guard {
                Some(guard) => serve_arty_guarded(listener, router(), stop, guard).await,
                None => serve_arty(listener, router(), stop).await,
            }
        });
        // Not on the blocking pool: it starts with one thread, which this would
        // keep from the requests.
        let (done, result) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || done.send(test(address)));
        let result = result.await.map_err(|error| error.to_string())?;
        shutdown.trigger();
        server.await.map_err(|error| error.to_string())?;
        result
    })
    .map_err(|error| error.to_string())?
}

#[test]
fn only_the_request_that_panics_fails() -> TestResult {
    let (guard, reports) = guard();
    assert_eq!(guard.check().status, HealthStatus::Healthy);
    let test = |address| -> Result<(), Box<dyn Error>> {
        let mut open = Client::new(address)?;
        assert!(open.get("/")?.ends_with("fine"));

        let mut other = Client::new(address)?;
        let answer = other.get("/panic/one")?;
        assert!(answer.starts_with("HTTP/1.1 500 "), "{answer}");
        assert!(!answer.contains("secret"), "{answer}");
        // The answer was complete, so even this connection goes on.
        let answer = other.get("/blocking")?;
        assert!(answer.ends_with("handled"), "{answer}");

        let answer = Client::new(address)?.get("/body")?;
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
        assert!(answer.contains("the first part"), "{answer}");
        assert!(!answer.ends_with("0\r\n\r\n"), "looks complete: {answer}");

        let many: Vec<_> = (0..16)
            .map(|_| std::thread::spawn(move || Client::new(address)?.get("/panic/many")))
            .collect();
        for thread in many {
            let answer = thread.join().map_err(|_| "a client panicked")??;
            assert!(answer.starts_with("HTTP/1.1 500 "), "{answer}");
        }
        assert!(open.get("/")?.ends_with("fine"));
        assert!(Client::new(address)?.get("/")?.ends_with("fine"));
        Ok(())
    };
    serve(Some(guard.clone()), move |address| {
        test(address).map_err(|error| error.to_string())
    })?;

    let reports = reports.lock().unwrap_or_else(PoisonError::into_inner);
    let ids: Vec<_> = reports
        .iter()
        .filter_map(|panic| panic.request_id.as_deref())
        .collect();
    assert_eq!(ids[..3], ["one", "blocking", "body"]);
    assert_eq!(ids[3..], ["many"; 16]);
    assert!(
        reports
            .iter()
            .all(|panic| panic.location.contains("panics.rs:"))
    );
    assert_eq!(reports[0].message, None);
    assert!(!reports[0].to_string().contains("secret"));
    assert_eq!(reports[1].message, Some("in blocking work"));
    assert_eq!(guard.count(), 19);
    assert_eq!(guard.check().status, HealthStatus::Degraded);
    Ok(())
}

#[test]
fn a_connection_loop_of_ones_own_can_use_the_guard() -> TestResult {
    let (guard, _) = guard();
    let dropped = Arc::new(());
    let held = Arc::clone(&dropped);
    let outcome = block_on_with(&BootOptions::new("own-loop"), |_| async move {
        let connection = exec::spawn_balanced(async move {
            guard
                .run(async move {
                    let _held = held;
                    tokio::task::yield_now().await;
                    panic!("one connection");
                })
                .await
        });
        connection.await.map_err(|error| error.to_string())
    })
    .map_err(|error| error.to_string())??;
    assert_eq!(outcome, Err::<(), _>(Panicked));
    assert_eq!(Arc::strong_count(&dropped), 1, "its guards are released");
    Ok(())
}

#[test]
fn without_a_guard_a_panic_in_a_request_stops_the_process() {
    let result = serve(None, |address| {
        let answer = Client::new(address).and_then(|mut client| client.get("/panic/one"));
        Err(format!("still running: {answer:?}"))
    });
    assert!(result.is_err_and(|error| error.contains("the runtime stopped")));
}

#[test]
fn a_panic_in_a_background_task_stops_the_process_despite_a_guard() {
    let (guard, _) = guard();
    let result = block_on_with(&BootOptions::new("background"), |_| async move {
        let started = guard.run(async {
            drop(exec::spawn(async { panic!("the accept loop") }));
        });
        let _ = started.await;
        std::future::pending::<()>().await;
    });
    assert!(result.is_err_and(|error| error.to_string().contains("the runtime stopped")));
}
