//! Keeps a product running after a panic in one request or connection.
//!
//! By default a panic in any task stops the process (ADR-0019), and that is
//! right for work the whole product depends on. A product that has made its
//! locks and clean-up safe can wrap single requests and connections in a
//! [`PanicGuard`].

use std::any::Any;
use std::backtrace::{Backtrace, BacktraceStatus};
use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::task::{Context, Poll};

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
    /// A request with its answer, rather than whatever a product wraps itself.
    whole_request: bool,
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
    /// A panic in the current work was reported, and may still be unwinding.
    static UNWINDING: Cell<bool> = const { Cell::new(false) };
}

/// Puts the previous work back, also while unwinding.
struct Entered(Option<Current>, bool);

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.0.take());
        UNWINDING.set(self.1);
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
    let _entered = Entered(CURRENT.replace(current), UNWINDING.replace(false));
    work()
}

impl Current {
    /// Everything that runs or drops guarded work goes through here.
    fn enter<T>(&self, work: impl FnOnce() -> T) -> Result<T, Panicked> {
        catch_unwind(AssertUnwindSafe(|| within(Some(self.clone()), work))).map_err(|_| Panicked)
    }

    async fn run<T>(self, work: impl Future<Output = T>) -> Result<T, Panicked> {
        let mut work = pin!(Some(work));
        let mut work = Work {
            future: work.as_mut(),
            current: &self,
        };
        poll_fn(|cx| match self.enter(|| work.poll(cx)) {
            Ok(poll) => poll.map(Ok),
            Err(panicked) => Poll::Ready(Err(panicked)),
        })
        .await
    }
}

/// Drops guarded work inside the guard: when it ended, when it panicked, and
/// when nobody waits for it any more. A destructor can panic too, for example
/// on a lock that the first panic poisoned.
struct Work<'a, F> {
    future: Pin<&'a mut Option<F>>,
    current: &'a Current,
}

impl<F: Future> Work<'_, F> {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<F::Output> {
        match self.future.as_mut().as_pin_mut() {
            Some(future) => future.poll(cx),
            None => Poll::Pending,
        }
    }
}

impl<F> Drop for Work<'_, F> {
    fn drop(&mut self) {
        let Self { future, current } = self;
        // A panic is already reported.
        let _ = current.enter(|| future.set(None));
    }
}

/// Names the request this code runs for, so that a panic can be matched with
/// what its client saw. Does nothing outside a [`PanicGuard`].
pub fn set_request_id(id: impl Into<String>) {
    if let Some(current) = current() {
        *lock(&current.request_id) = Some(id.into());
    }
}

/// Runs work for the request that [`carry_request`] was called in.
pub type CarriedRequest = Box<dyn FnOnce(&mut dyn FnMut()) + Send>;

/// Takes the current guarded request along to a thread that the runtime didn't start.
/// What it returns runs work there, and a panic in it is reported and counted like one in
/// the request itself. It doesn't catch the panic: whoever runs the thread does.
///
/// `azuniverse-store` works on threads of its own. Tell it once, at the start:
///
/// ```ignore
/// azuniverse_store::set_caller_scope(azuniverse_runtime::carry_request);
/// ```
pub fn carry_request() -> CarriedRequest {
    let request = current();
    Box::new(move |work| within(request, work))
}

fn lock(id: &Mutex<Option<String>>) -> std::sync::MutexGuard<'_, Option<String>> {
    id.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What became of a panic.
pub(crate) enum Reported {
    /// The caller has to print it: it isn't in guarded work, or Rust is about to
    /// abort the process.
    No,
    /// The guard catches it next.
    Guarded,
    /// The one before may still be unwinding, and then the process ends now.
    /// The log has to be written before the hook returns.
    MaybeLast,
}

/// What Rust says when a panic can't unwind any further. There is no stable way
/// to ask; `tests/fatal_panics.rs` notices if the words change.
const ABORTING: [&str; 2] = [
    "panic in a destructor during cleanup",
    "panic in a function that cannot unwind",
];

pub(crate) fn aborts(panic: &PanicHookInfo<'_>) -> bool {
    fixed_text(panic.payload()).is_some_and(|text| ABORTING.contains(&text))
}

/// Reports a panic in guarded work.
pub(crate) fn report_guarded(panic: &PanicHookInfo<'_>) -> Reported {
    let Some(current) = current().filter(|_| !aborts(panic)) else {
        return Reported::No;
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
    if UNWINDING.replace(true) {
        Reported::MaybeLast
    } else {
        Reported::Guarded
    }
}

/// [`LogWriter::catch_panics`](crate::LogWriter::catch_panics) asks
/// [`report_guarded`] by itself, so a guard must not hide it.
static HOOK: Once = Once::new();

pub(crate) fn hook_is_set() {
    HOOK.call_once(|| {});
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
        HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |panic| {
                match report_guarded(panic) {
                    Reported::Guarded => {}
                    Reported::MaybeLast => crate::drain_log(),
                    Reported::No => {
                        if aborts(panic) {
                            // The report before this one may still be waiting.
                            crate::drain_log();
                        }
                        previous(panic);
                    }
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
    /// guards are released, but code after an `await` never runs. A panic in a
    /// destructor is caught as well, also when nobody waits for the result.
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
        // The answer's body still needs the ID that is set in here.
        let request = current().filter(|current| current.whole_request);
        Current {
            guard: self.clone(),
            whole_request: request.is_some(),
            request_id: request
                .map(|request| request.request_id)
                .unwrap_or_default(),
        }
        .run(work)
        .await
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
    use super::{Current, PanicGuard, Panicked, Poll};
    use axum::body::{Body, Bytes};
    use axum::response::{IntoResponse as _, Response};
    use hyper::StatusCode;
    use hyper::body::{Frame, SizeHint};
    use std::pin::Pin;
    use std::task::Context;

    impl PanicGuard {
        /// Runs a request and the body of its answer.
        pub(crate) async fn respond<E>(
            &self,
            work: impl Future<Output = Result<Response, E>>,
        ) -> Result<Response, E> {
            let current = Current {
                guard: self.clone(),
                request_id: Default::default(),
                whole_request: true,
            };
            match current.clone().run(work).await {
                Ok(Ok(response)) => Ok(response.map(|body| {
                    Body::new(GuardedBody {
                        body: Some(body),
                        current,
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
        /// Gone after a panic.
        body: Option<Body>,
        current: Current,
    }

    impl Drop for GuardedBody {
        fn drop(&mut self) {
            let Self { body, current } = self;
            // A panic is already reported.
            let _ = current.enter(|| drop(body.take()));
        }
    }

    impl hyper::body::Body for GuardedBody {
        type Data = Bytes;
        type Error = axum::Error;

        fn poll_frame(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
            let Self { body, current } = self.get_mut();
            let Some(running) = body else {
                return Poll::Ready(None);
            };
            match current.enter(|| Pin::new(running).poll_frame(cx)) {
                Ok(frame) => frame,
                Err(panicked) => {
                    let _ = current.enter(|| drop(body.take()));
                    Poll::Ready(Some(Err(axum::Error::new(panicked))))
                }
            }
        }

        fn is_end_stream(&self) -> bool {
            let ended = || self.body.as_ref().is_none_or(Body::is_end_stream);
            // After a panic, the next poll decides what happens to the answer.
            self.current.enter(ended).unwrap_or(false)
        }

        fn size_hint(&self) -> SizeHint {
            let hint = || self.body.as_ref().map(Body::size_hint);
            self.current.enter(hint).ok().flatten().unwrap_or_default()
        }
    }
}
