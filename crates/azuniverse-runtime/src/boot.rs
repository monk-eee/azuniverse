//! Process bootstrap, extracted from Azuifer v0.4.0's `src/boot.rs`
//! (ADR-0078 Phase 1).
//!
//! A Microsoft Oxidizer `arty` runtime with one worker drives the product's
//! top-level future. The worker enters a Tokio context through `arty_tokio`,
//! because the HTTP, TLS and signal stack still needs Tokio's reactor. The
//! Seismograph monitor stays disabled so an emulator never opens a
//! diagnostics socket.

use std::future::Future;

use arty::runtime::Runtime;
use arty::runtime::policy::{MonitorPolicy, WorkersPolicy};
use arty_tokio::TokioCompatExt as _;
use ohno::{AppError, IntoAppError as _};

pub use arty::task::Context as TaskContext;

/// Runs the future that `factory` builds to completion and returns its
/// output. The future is built on the worker, so it need not be `Send`.
///
/// # Errors
///
/// Returns an [`AppError`] if either runtime cannot start or the runtime stops
/// before the future finishes. Panics in the future surface as errors.
pub fn block_on<FF, F, R>(factory: FF) -> Result<R, AppError>
where
    FF: FnOnce(TaskContext) -> F + Send,
    F: Future<Output = R>,
    R: Send + 'static,
{
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .into_app_err("could not start the I/O runtime")?;
    let runtime = Runtime::builder()
        .workers(WorkersPolicy::exactly(1))
        .monitor(MonitorPolicy::disabled())
        .tokio_compat_with(tokio.handle())
        .build()
        .into_app_err("could not start the runtime")?;
    let result = runtime
        .scheduler()
        .block_on(factory)
        .into_app_err("the runtime stopped before the server finished");
    // The future has finished; failing to join idle workers changes nothing for the caller.
    let _ = runtime.stop();
    result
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

    #[test]
    fn the_worker_can_use_tokio_io_tasks_and_blocking_offload() -> Result<(), AppError> {
        disable_seismograph_recording();
        let sum = block_on(|_| async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.ok()?;
            listener.local_addr().ok()?;
            let spawned = exec::spawn(async { 20 }).await.ok()?;
            let blocking = exec::spawn_blocking(|| 22).await.ok()?;
            Some(spawned + blocking)
        })?;
        assert_eq!(sum, Some(42));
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
