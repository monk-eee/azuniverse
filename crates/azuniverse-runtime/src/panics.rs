//! Keeps a product running after a panic in one request or connection.
//!
//! By default a panic in any task stops the process (ADR-0019), and that is
//! right for work the whole product depends on. A product that has made its
//! locks and clean-up safe can wrap single requests and connections in a
//! [`PanicGuard`].

use std::any::Any;
use std::backtrace::{Backtrace, BacktraceStatus};
use std::cell::RefCell;
use std::fmt;
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::task::Poll;

use crate::health::{ComponentReport, HealthProbe};

/// Catches panics in single requests and connections, and reports and counts
/// them. Clones share the count.
#[derive(Clone)]
pub struct PanicGuard(Arc<Shared>);

struct Shared {
    report: Box<dyn Fn(&CaughtPanic) + Send + Sync>,
    count: AtomicU64,
}

impl fmt::Debug for PanicGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PanicGuard")
            .field("count", &self.count())
            .finish_non_exhaustive()
    }
}

/// A panic that ended one request or connection.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CaughtPanic {
    /// The source file, line and column.
    pub location: String,
    /// The message, if it is a fixed text. One that was put together at run time
    /// can contain a request's data, so it is left out.
    pub message: Option<&'static str>,
    /// What the product passed to [`set_request_id`].
    pub request_id: Option<String>,
    /// Only when `RUST_BACKTRACE` asks for one.
    pub backtrace: Option<String>,
}

impl fmt::Display for CaughtPanic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a request panicked at {}", self.location)?;
        match self.message {
            Some(message) => write!(f, ": {message}")?,
            None => f.write_str(" (the message is left out, because it can contain data)")?,
        }
        if let Some(id) = &self.request_id {
            write!(f, "; request ID {id}")?;
        }
        if let Some(backtrace) = &self.backtrace {
            write!(f, "\n{backtrace}")?;
        }
        Ok(())
    }
}

/// The guarded work panicked, and its future was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panicked;

impl fmt::Display for Panicked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the request panicked")
    }
}

impl std::error::Error for Panicked {}

/// The guarded work a thread is busy with.
#[derive(Clone)]
pub(crate) struct Current {
    guard: PanicGuard,
    request_id: Arc<Mutex<Option<String>>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
}

/// Puts the previous work back, also while unwinding.
struct Entered(Option<Current>);

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.0.take());
    }
}

/// The panic hook asks this too, even on a thread that is ending.
pub(crate) fn current() -> Option<Current> {
    CURRENT
        .try_with(|current| current.borrow().clone())
        .ok()
        .flatten()
}

/// Runs blocking work on behalf of a guarded request, so that a panic in it is
/// reported the same way.
pub(crate) fn within<T>(current: Option<Current>, work: impl FnOnce() -> T) -> T {
    let _entered = Entered(CURRENT.replace(current));
    work()
}

/// Names the request this code runs for, so that a panic can be matched with
/// what its client saw. Does nothing outside a [`PanicGuard`].
pub fn set_request_id(id: impl Into<String>) {
    CURRENT.with_borrow(|current| {
        if let Some(current) = current {
            *lock(&current.request_id) = Some(id.into());
        }
    });
}

fn lock(id: &Mutex<Option<String>>) -> std::sync::MutexGuard<'_, Option<String>> {
    id.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reports a panic in guarded work. Returns false for any other panic, which
/// the caller has to print.
pub(crate) fn report_guarded(panic: &PanicHookInfo<'_>) -> bool {
    let Some(current) = current() else {
        return false;
    };
    let trace = Backtrace::capture();
    let caught = CaughtPanic {
        location: panic
            .location()
            .map_or_else(|| "an unknown place".to_owned(), ToString::to_string),
        message: fixed_text(panic.payload()),
        request_id: lock(&current.request_id).clone(),
        backtrace: (trace.status() == BacktraceStatus::Captured).then(|| trace.to_string()),
    };
    current.guard.0.count.fetch_add(1, Ordering::Relaxed);
    (current.guard.0.report)(&caught);
    true
}

/// `panic!("text")` carries a `&'static str`; anything formatted is a `String`.
fn fixed_text(payload: &(dyn Any + Send)) -> Option<&'static str> {
    payload.downcast_ref::<&'static str>().copied()
}

impl PanicGuard {
    /// `report` runs on the panicking thread and should log the panic at once. It
    /// must not panic.
    ///
    /// Create the guard after [`init_logging`](crate::init_logging) or
    /// [`LogWriter::catch_panics`](crate::LogWriter::catch_panics) if you use
    /// them. Panics outside guarded work are printed as before.
    pub fn new(report: impl Fn(&CaughtPanic) + Send + Sync + 'static) -> Self {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |panic| {
                if !report_guarded(panic) {
                    previous(panic);
                }
            }));
        });
        Self(Arc::new(Shared {
            report: Box::new(report),
            count: AtomicU64::new(0),
        }))
    }

    /// How many requests and connections panicked, for a metric.
    pub fn count(&self) -> u64 {
        self.0.count.load(Ordering::Relaxed)
    }

    /// Runs one request or connection. After a panic its future is dropped, so
    /// guards are released, but code after an `await` never runs.
    ///
    /// Tasks it spawns are not guarded: a panic there stops the process, unless
    /// they call this themselves. Blocking work started with
    /// [`exec::spawn_blocking`](crate::exec::spawn_blocking) is reported here
    /// and ends in a `JoinError`.
    ///
    /// # Errors
    ///
    /// Returns [`Panicked`] after a panic, which is already reported. Answer 500
    /// if no response has started, or close the connection.
    pub async fn run<T>(&self, work: impl Future<Output = T>) -> Result<T, Panicked> {
        let request_id = Arc::default();
        self.run_as(&request_id, work).await
    }

    async fn run_as<T>(
        &self,
        request_id: &Arc<Mutex<Option<String>>>,
        work: impl Future<Output = T>,
    ) -> Result<T, Panicked> {
        let mut work = pin!(work);
        poll_fn(|cx| self.poll(request_id, || work.as_mut().poll(cx))).await
    }

    fn poll<T>(
        &self,
        request_id: &Arc<Mutex<Option<String>>>,
        poll: impl FnOnce() -> Poll<T>,
    ) -> Poll<Result<T, Panicked>> {
        let current = Current {
            guard: self.clone(),
            request_id: Arc::clone(request_id),
        };
        catch_unwind(AssertUnwindSafe(|| within(Some(current), poll)))
            .map_or(Poll::Ready(Err(Panicked)), |poll| poll.map(Ok))
    }
}

/// Healthy until something panics, then degraded: the product still serves, and
/// `/status` says how often it happened.
impl HealthProbe for PanicGuard {
    fn check(&self) -> ComponentReport {
        match self.count() {
            0 => ComponentReport::healthy("panics"),
            count => ComponentReport::degraded(
                "panics",
                format!("{count} requests or connections panicked since the start; see the log"),
            ),
        }
    }
}

#[cfg(feature = "axum")]
pub(crate) mod http {
    use super::{Mutex, PanicGuard, Panicked, Poll};
    use axum::body::{Body, Bytes};
    use axum::response::{IntoResponse as _, Response};
    use hyper::StatusCode;
    use hyper::body::{Frame, SizeHint};
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::Context;

    impl PanicGuard {
        /// Runs a request and the body of its answer.
        pub(crate) async fn respond<E>(
            &self,
            work: impl Future<Output = Result<Response, E>>,
        ) -> Result<Response, E> {
            let request_id = Arc::default();
            match self.run_as(&request_id, work).await {
                Ok(Ok(response)) => Ok(response.map(|body| {
                    Body::new(GuardedBody {
                        body,
                        guard: self.clone(),
                        request_id,
                    })
                })),
                Ok(Err(error)) => Err(error),
                Err(Panicked) => {
                    Ok((StatusCode::INTERNAL_SERVER_ERROR, "internal error\n").into_response())
                }
            }
        }
    }

    /// An answer that has started can't become a 500, so a panic cuts it off.
    struct GuardedBody {
        body: Body,
        guard: PanicGuard,
        request_id: Arc<Mutex<Option<String>>>,
    }

    impl hyper::body::Body for GuardedBody {
        type Data = Bytes;
        type Error = axum::Error;

        fn poll_frame(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
            let this = self.get_mut();
            let body = Pin::new(&mut this.body);
            match this.guard.poll(&this.request_id, || body.poll_frame(cx)) {
                Poll::Ready(Ok(frame)) => Poll::Ready(frame),
                Poll::Ready(Err(panicked)) => {
                    this.body = Body::empty();
                    Poll::Ready(Some(Err(axum::Error::new(panicked))))
                }
                Poll::Pending => Poll::Pending,
            }
        }

        fn is_end_stream(&self) -> bool {
            self.body.is_end_stream()
        }

        fn size_hint(&self) -> SizeHint {
            self.body.size_hint()
        }
    }
}
