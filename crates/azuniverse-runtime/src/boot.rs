//! Thread-per-core `arty` process bootstrap, extracted from Azuifer's
//! `src/boot.rs` (ADR-0082).
//!
//! `arty` owns execution with one async worker per available core
//! (`<name>-async-<n>`). Every task and connection goes through [`crate::exec`]
//! onto those workers. A one-thread Tokio runtime (`<name>-reactor`) serves as
//! the passive OS socket and timer reactor via
//! `arty_tokio::TokioCompatExt::tokio_compat_with`. Blocking work has threads of its
//! own (`<name>-blocking-<n>`, up to 512 by default). Short jobs share a warm
//! one, and a slow job holds up no other. The
//! Seismograph monitor stays disabled by default (`MonitorPolicy::disabled()`)
//! so an emulator opens no diagnostics socket unless profiling opts in.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};

use arty::runtime::Runtime;
use arty::runtime::policy::MonitorPolicy;
use arty_tokio::TokioCompatExt as _;
use ohno::{AppError, IntoAppError as _};

use crate::threads::{Threads, use_every_cpu};

pub use arty::task::Context as TaskContext;

/// Default shared blocking-pool thread limit, matching Tokio's default so
/// offloaded SQLite and filesystem work keeps the same concurrency on `arty`.
pub const DEFAULT_BLOCKING_THREADS: usize = 512;

/// Configuration for [`block_on_with`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootOptions {
    name: String,
    blocking_threads: usize,
    seismograph_monitor: bool,
}

impl BootOptions {
    /// Production defaults for a runtime named `name`: one `arty` async worker
    /// per available core (`ThreadPool::per_processor()`), up to 512 shared blocking
    /// threads, a 1-thread passive Tokio reactor named `<name>-reactor`, and
    /// the Seismograph diagnostics monitor disabled.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            blocking_threads: DEFAULT_BLOCKING_THREADS,
            seismograph_monitor: false,
        }
    }

    /// Enables or disables `arty`'s local Seismograph CLI monitor endpoint.
    /// Off by default so emulators open no extra socket unless requested.
    pub fn with_seismograph_monitor(mut self, enabled: bool) -> Self {
        self.seismograph_monitor = enabled;
        self
    }

    /// Caps the shared blocking pool size (clamped to at least 1).
    pub fn with_blocking_threads(mut self, max_threads: usize) -> Self {
        self.blocking_threads = max_threads.max(1);
        self
    }

    /// Runtime name used for worker and reactor thread prefixes.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the Seismograph monitor is enabled.
    pub fn seismograph_monitor(&self) -> bool {
        self.seismograph_monitor
    }

    /// Maximum number of threads in the shared blocking pool.
    pub fn blocking_threads(&self) -> usize {
        self.blocking_threads
    }
}

impl Default for BootOptions {
    fn default() -> Self {
        Self::new("azuniverse")
    }
}

/// The Seismograph monitor policy: disabled unless profiling explicitly opts in.
fn monitor_policy(monitor: bool) -> MonitorPolicy {
    if monitor {
        MonitorPolicy::enabled()
    } else {
        MonitorPolicy::disabled()
    }
}

/// The reactor starts first.
fn thread_names(runtime: &str) -> impl Fn() -> String + Send + Sync + 'static {
    let runtime = runtime.to_owned();
    let started = AtomicUsize::new(0);
    move || match started.fetch_add(1, Ordering::Relaxed) {
        0 => format!("{runtime}-reactor"),
        thread => format!("{runtime}-tokio-{}", thread - 1),
    }
}

struct DrainLog;

impl Drop for DrainLog {
    fn drop(&mut self) {
        crate::logging::drain_log_on_exit();
    }
}

/// Runs the future that `factory` builds on a thread-per-core `arty` runtime
/// configured by `options` and returns its output.
///
/// The future is built on an `arty` worker after every worker has been
/// registered, so it need not be `Send`. When it completes,
/// the `arty` runtime stops first (cancelling pending tasks and letting
/// started blocking work finish) before the passive Tokio reactor is dropped.
/// Then it waits up to a second for the last log lines, reporting any timeout.
/// See [`crate::drain_log`].
///
/// # Errors
///
/// Returns an [`AppError`] if either runtime cannot start, worker registration
/// fails, or the runtime stops before the future finishes. Panics in the
/// future surface as errors.
pub fn block_on_with<FF, F, R>(options: &BootOptions, factory: FF) -> Result<R, AppError>
where
    FF: FnOnce(TaskContext) -> F + Send,
    F: Future<Output = R>,
    R: Send + 'static,
{
    let _drain = DrainLog;
    let parallelism = std::thread::available_parallelism().ok();
    let reactor = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name_fn(thread_names(&options.name))
        .max_blocking_threads(options.blocking_threads.max(1))
        .on_thread_start(use_every_cpu())
        .enable_all()
        .build()
        .into_app_err("could not start the I/O reactor")?;
    let runtime = Runtime::builder()
        .name(options.name.clone())
        .thread_pool(Threads::new(
            &options.name,
            options.blocking_threads,
            reactor.handle().clone(),
        ))
        .monitor(monitor_policy(options.seismograph_monitor))
        .tokio_compat_with(reactor.handle())
        .build()
        .into_app_err("could not start the runtime")?;
    let result = runtime.scheduler().block_on(move |cx| async move {
        crate::exec::install_workers(&cx, parallelism).await?;
        Ok::<_, arty::task::JoinError>(factory(cx).await)
    });
    // Stop arty workers before dropping the Tokio reactor their tasks registered with.
    // The server has already stopped; failing to join idle workers changes nothing for the caller.
    let _ = runtime.stop();
    drop(reactor);
    result
        .into_app_err("the runtime stopped before the server finished")?
        .into_app_err("could not register the runtime workers")
}

/// Runs the future that `factory` builds on the default thread-per-core `arty`
/// runtime (`BootOptions::new("azuniverse")`, monitor off).
///
/// # Errors
///
/// As for [`block_on_with`].
pub fn block_on<FF, F, R>(factory: FF) -> Result<R, AppError>
where
    FF: FnOnce(TaskContext) -> F + Send,
    F: Future<Output = R>,
    R: Send + 'static,
{
    block_on_with(&BootOptions::default(), factory)
}

/// Keeps Seismograph runtime recording at its disabled default, as Azuifer
/// does at telemetry startup. Call once before serving.
pub fn disable_seismograph_recording() {
    seismograph::recorder(seismograph::recorder::Configuration::default());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec;
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn thread_name() -> String {
        std::thread::current().name().unwrap_or_default().to_owned()
    }

    #[test]
    fn startup_parallelism_is_scoped_to_the_booted_runtime() -> Result<(), AppError> {
        let expected = std::thread::available_parallelism().ok();
        assert_eq!(exec::startup_parallelism(), None);
        let (root, balanced, blocking) = block_on(|_| async {
            let balanced = exec::spawn_balanced(async { exec::startup_parallelism() }).await?;
            let blocking = exec::spawn_blocking(exec::startup_parallelism).await?;
            Ok::<_, exec::JoinError>((exec::startup_parallelism(), balanced, blocking))
        })?
        .map_err(|err| ohno::app_err!("parallelism probe stopped: {err}"))?;
        assert_eq!((root, balanced, blocking), (expected, expected, expected));
        assert_eq!(exec::startup_parallelism(), None);
        Ok(())
    }

    #[test]
    fn tasks_and_blocking_work_run_on_arty_with_the_tokio_reactor() -> Result<(), AppError> {
        disable_seismograph_recording();
        let options = BootOptions::new("boot-test");
        assert!(!options.seismograph_monitor());
        assert_eq!(options.blocking_threads(), DEFAULT_BLOCKING_THREADS);

        let (root, spawned, balanced, blocking, reactor_in_blocking) =
            block_on_with(&options, |_| async {
                tokio::time::sleep(Duration::from_millis(5)).await;
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.ok()?;
                listener.local_addr().ok()?;
                let spawned = exec::spawn(async {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    thread_name()
                })
                .await
                .ok()?;
                let mut balanced = BTreeSet::new();
                for _ in 0..8 {
                    balanced.insert(exec::spawn_balanced(async { thread_name() }).await.ok()?);
                }
                let (blocking, reactor) = exec::spawn_blocking(|| {
                    (thread_name(), tokio::runtime::Handle::try_current().is_ok())
                })
                .await
                .ok()?;
                Some((thread_name(), spawned, balanced, blocking, reactor))
            })?
            .ok_or_else(|| ohno::app_err!("boot verification task failed"))?;

        assert!(root.starts_with("boot-test-async-"), "{root}");
        assert!(spawned.starts_with("boot-test-async-"), "{spawned}");
        assert!(
            balanced
                .iter()
                .all(|name| name.starts_with("boot-test-async-")),
            "{balanced:?}"
        );
        if std::thread::available_parallelism().is_ok_and(|cpus| cpus.get() > 1) {
            assert!(
                balanced.len() > 1,
                "expected multiple workers: {balanced:?}"
            );
        }
        assert!(blocking.starts_with("boot-test-blocking-"), "{blocking}");
        assert!(reactor_in_blocking);
        Ok(())
    }

    #[test]
    fn slow_blocking_work_holds_up_no_other() -> Result<(), AppError> {
        let quick = block_on(|_| async {
            let mut slow = Vec::new();
            for _ in 0..8 {
                let (release, released) = std::sync::mpsc::channel::<()>();
                slow.push(release);
                drop(exec::spawn_blocking(move || released.recv()));
            }
            // The second one is how `azuniverse-store` reads.
            let quick = async {
                exec::spawn_blocking(|| {}).await?;
                exec::spawner().spawn_blocking(|| {}).await
            };
            let quick = tokio::time::timeout(Duration::from_secs(10), quick).await;
            drop(slow);
            quick
        })?;
        assert!(matches!(quick, Ok(Ok(()))), "{quick:?}");
        Ok(())
    }

    /// `available_parallelism` counts the CPUs this thread may use on Linux.
    #[test]
    fn blocking_threads_can_use_every_cpu_whichever_worker_starts_them() -> Result<(), AppError> {
        let expected = std::thread::available_parallelism().ok();
        let found = block_on(|_| async {
            let cpus = || std::thread::available_parallelism().ok();
            let shared = exec::spawn_blocking(cpus).await?;
            let tokio = exec::Spawner::new_tokio(None).spawn_blocking(cpus).await?;
            Ok::<_, exec::JoinError>((shared, tokio))
        })?
        .map_err(|error| ohno::app_err!("the probe stopped: {error}"))?;
        assert_eq!(found, (expected, expected));
        Ok(())
    }

    #[test]
    fn stopping_lets_started_blocking_work_finish_with_its_timers() -> Result<(), AppError> {
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        block_on(move |_| async move {
            let (started, running) = tokio::sync::oneshot::channel();
            drop(exec::spawn_blocking(move || {
                let _ = started.send(());
                // Long enough that everything else has stopped.
                std::thread::sleep(Duration::from_millis(300));
                let timer = async { tokio::time::sleep(Duration::from_millis(1)).await };
                tokio::runtime::Handle::current().block_on(timer);
                flag.store(true, Ordering::SeqCst);
            }));
            let _ = running.await;
        })?;
        assert!(finished.load(Ordering::SeqCst));
        Ok(())
    }

    #[test]
    fn non_send_futures_run_and_each_call_gets_a_fresh_runtime() -> Result<(), AppError> {
        for expected in 0..3 {
            let value = block_on(move |_| async move {
                let local = std::rc::Rc::new(expected);
                tokio::task::yield_now().await;
                *local
            })?;
            assert_eq!(value, expected);
        }
        Ok(())
    }
}
