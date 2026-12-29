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
    Admin, AdminAuth, AdminToken, CaughtPanic, MetricsRenderer, PanicGuard, Panicked, Shutdown,
    carry_request, exec, serve_admin_guarded, serve_arty, serve_arty_guarded, set_request_id,
};
use hyper_util::rt::{TokioExecutor, TokioIo};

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

/// Clean-up that fails too, for example on a lock that the first panic poisoned.
struct FailsToCleanUp;

impl Drop for FailsToCleanUp {
    fn drop(&mut self) {
        panic!("in the clean-up");
    }
}

struct BreaksOffTwice(BreaksOff, FailsToCleanUp);

impl hyper::body::Body for BreaksOffTwice {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Infallible>>> {
        Pin::new(&mut self.0).poll_frame(cx)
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

/// The admin token every request carries; the data listener ignores it.
const TOKEN: &str = "azadm_panics_0123456789abcdef0123456789abcdef";

impl Client {
    fn new(address: SocketAddr) -> std::io::Result<Self> {
        let stream = TcpStream::connect(address)?;
        stream.set_read_timeout(Some(Duration::from_secs(20)))?;
        Ok(Self(stream))
    }

    /// Everything until the answer is complete or the connection ends.
    fn get(&mut self, path: &str) -> std::io::Result<String> {
        self.get_as("localhost", path)
    }

    fn get_as(&mut self, host: &str, path: &str) -> std::io::Result<String> {
        let request =
            format!("GET {path} HTTP/1.1\r\nhost: {host}\r\nauthorization: Bearer {TOKEN}\r\n\r\n");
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
    router: Router,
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
                Some(guard) => serve_arty_guarded(listener, router, stop, guard).await,
                None => serve_arty(listener, router, stop).await,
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
    serve(Some(guard.clone()), router(), move |address| {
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
fn the_admin_listener_shares_the_guard() -> TestResult {
    let (guard, reports) = guard();
    let metrics: MetricsRenderer = Arc::new(|_| -> String { panic!("in the metrics") });
    let auth = AdminAuth::new("panics", AdminToken::parse(TOKEN)?);
    let admin = Admin::new("panics", "1", auth)
        .with_metrics(metrics)
        .with_routes(Router::new().route(
            "/panic",
            get(|| async {
                set_request_id("admin");
                panic!("in an admin route");
            }),
        ));
    let test = |data: SocketAddr, admin: SocketAddr| -> Result<(), Box<dyn Error>> {
        let mut open = Client::new(admin)?;
        assert!(open.get("/healthz")?.ends_with("ok\n"));
        for (address, path) in [
            (admin, "/panic"),
            (admin, "/metrics"),
            (data, "/panic/data"),
        ] {
            let answer = Client::new(address)?.get(path)?;
            assert!(answer.starts_with("HTTP/1.1 500 "), "{path}: {answer}");
        }
        let answer = Client::new(admin)?.get_as("other.example", "/panic")?;
        assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
        assert!(open.get("/healthz")?.ends_with("ok\n"));
        Ok(())
    };
    let shared = guard.clone();
    block_on_with(&BootOptions::new("admin-panics"), |_| async move {
        let listen = || tokio::net::TcpListener::bind("127.0.0.1:0");
        let (data, admin_listener) = (listen().await?, listen().await?);
        let addresses = (data.local_addr()?, admin_listener.local_addr()?);
        let stop = Shutdown::new();
        let servers = (
            exec::spawn(serve_arty_guarded(
                data,
                router(),
                stop.clone(),
                shared.clone(),
            )),
            exec::spawn(serve_admin_guarded(
                admin_listener,
                admin,
                stop.clone(),
                shared,
            )),
        );
        let (done, result) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            done.send(test(addresses.0, addresses.1).map_err(|error| error.to_string()))
        });
        let result = result.await.map_err(std::io::Error::other)?;
        stop.trigger();
        servers.0.await.map_err(std::io::Error::other)?;
        servers.1.await.map_err(std::io::Error::other)??;
        result.map_err(std::io::Error::other)
    })
    .map_err(|error| error.to_string())??;

    let reports = reports.lock().unwrap_or_else(PoisonError::into_inner);
    let seen: Vec<_> = reports
        .iter()
        .map(|panic| (panic.request_id.as_deref(), panic.message))
        .collect();
    assert_eq!(
        seen,
        [
            (Some("admin"), Some("in an admin route")),
            (None, Some("in the metrics")),
            (Some("data"), None),
        ]
    );
    assert_eq!(guard.count(), 3);
    Ok(())
}

/// Each request is a task of its own in HTTP/2, so the connection's guard doesn't
/// cover it.
#[test]
fn over_http2_the_clean_up_of_a_request_is_guarded_too() -> TestResult {
    static WAITING: tokio::sync::Notify = tokio::sync::Notify::const_new();

    let (guard, reports) = guard();
    let inner = guard.clone();
    let router = router()
        .route(
            "/twice",
            get(|| async {
                set_request_id("twice");
                Body::new(BreaksOffTwice(BreaksOff(0), FailsToCleanUp))
            }),
        )
        .route(
            "/cancelled",
            get(|| async {
                set_request_id("cancelled");
                let _clean_up = FailsToCleanUp;
                WAITING.notify_one();
                std::future::pending::<()>().await;
            }),
        )
        .route(
            "/inner",
            get(|| async move {
                let answer = async {
                    set_request_id("inner");
                    Body::new(BreaksOff(0))
                };
                let answer = inner.run(inner.run(answer)).await.flatten();
                answer.map_err(|error| error.to_string())
            }),
        );
    let counted = guard.clone();
    let test = async move |address: SocketAddr| -> Result<(), Box<dyn Error>> {
        let stream = TokioIo::new(tokio::net::TcpStream::connect(address).await?);
        let (client, connection) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), stream).await?;
        drop(tokio::spawn(connection));
        let get = |path: &str| {
            let request = hyper::Request::get(format!("http://{address}{path}"));
            let request = request.body(Body::empty());
            let mut client = client.clone();
            async move { Ok::<_, Box<dyn Error>>(client.send_request(request?).await?) }
        };
        assert_eq!(get("/panic/two").await?.status(), 500);
        for path in ["/twice", "/inner"] {
            let answer = get(path).await?;
            assert_eq!(answer.status(), 200, "{path}");
            let body = axum::body::to_bytes(Body::new(answer.into_body()), 1024).await;
            assert!(body.is_err(), "{path} looks complete");
        }
        tokio::select! {
            answer = get("/cancelled") => return Err(format!("not cancelled: {answer:?}").into()),
            () = WAITING.notified() => {}
        }
        while counted.count() < 5 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(get("/").await?.status(), 200);
        Ok(())
    };
    serve(Some(guard), router, move |address| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let limited = async { tokio::time::timeout(Duration::from_secs(20), test(address)).await };
        match runtime.block_on(limited) {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(_) => Err("the server stopped answering".to_owned()),
        }
    })?;

    let reports = reports.lock().unwrap_or_else(PoisonError::into_inner);
    let seen: Vec<_> = reports
        .iter()
        .map(|panic| (panic.request_id.as_deref(), panic.message))
        .collect();
    assert_eq!(
        seen,
        [
            (Some("two"), None),
            (Some("twice"), Some("halfway")),
            (Some("twice"), Some("in the clean-up")),
            (Some("inner"), Some("halfway")),
            (Some("cancelled"), Some("in the clean-up")),
        ]
    );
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
fn work_on_a_thread_of_ones_own_belongs_to_the_request() -> TestResult {
    let (guard, reports) = guard();
    let counted = guard.clone();
    let caught = block_on_with(&BootOptions::new("own-thread"), |_| async move {
        let request = guard.run(async {
            set_request_id("writer");
            let request = carry_request();
            std::thread::spawn(move || {
                let write = || request(&mut || panic!("in a write"));
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(write)).is_err()
            })
            .join()
        });
        request.await
    })
    .map_err(|error| error.to_string())??;
    assert!(matches!(caught, Ok(true)), "the thread catches it");
    let reports = reports.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].request_id.as_deref(), Some("writer"));
    assert_eq!(reports[0].message, Some("in a write"));
    assert_eq!(counted.count(), 1);
    Ok(())
}

#[test]
fn without_a_guard_a_panic_in_a_request_stops_the_process() {
    let result = serve(None, router(), |address| {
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
