use std::{future::Future, time::Duration};

use tokio::time::{Instant, timeout_at};

#[derive(Debug, PartialEq, Eq)]
pub enum StartupError<E> {
    InvalidTimeout,
    TimedOut,
    LaunchOrReadiness(E),
}

/// Measures from before launch until the caller's readiness future resolves.
/// The launch future runs on the calling task. On Linux a process started
/// directly from a pinned worker inherits its CPU mask. Under Azuniverse's
/// `arty` bootstrap, launch it via `azuniverse_runtime::exec::spawn_blocking`.
/// The caller owns process cleanup, including if this drops the future at the deadline.
pub async fn measure_startup<F, Fut, T, E>(
    max_wait: Duration,
    launch_until_ready: F,
) -> Result<(T, Duration), StartupError<E>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    #![expect(
        clippy::disallowed_methods,
        reason = "a benchmark measures real startup latency on the host's monotonic clock"
    )]
    let start = Instant::now();
    let deadline = start
        .checked_add(max_wait)
        .filter(|&deadline| deadline > start)
        .ok_or(StartupError::InvalidTimeout)?;
    let outcome = timeout_at(deadline, async { launch_until_ready().await }).await;
    let end = Instant::now();
    match outcome {
        Ok(result) if end < deadline => result
            .map(|ready| (ready, end - start))
            .map_err(StartupError::LaunchOrReadiness),
        _ => Err(StartupError::TimedOut),
    }
}

/// Current resident memory in bytes (not lifetime peak). Returns `None` for a missing
/// or inaccessible process or an unsupported OS. Run off the async executor's worker
/// threads if sampling during an async workflow.
pub fn process_rss_bytes(pid: u32) -> Option<u64> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

        let pid = Pid::from_u32(pid);
        let mut system = System::new().ok()?;
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        system
            .process(pid)
            .map(|process| process.memory())
            .filter(|&bytes| bytes > 0)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = pid;
        None
    }
}
