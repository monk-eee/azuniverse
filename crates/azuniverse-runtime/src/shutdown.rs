use std::io;
use std::sync::Arc;

use tokio::sync::watch;

/// A cloneable, one-way shutdown latch.
///
/// Any clone can [`trigger`](Self::trigger) it; every [`wait`](Self::wait)
/// then completes, including waits that start afterwards. Tests trigger it
/// directly; binaries usually pass it to [`shutdown_on_signal`].
#[derive(Debug, Clone)]
pub struct Shutdown {
    sender: Arc<watch::Sender<bool>>,
}

impl Shutdown {
    /// An untriggered latch.
    pub fn new() -> Self {
        Self {
            sender: Arc::new(watch::Sender::new(false)),
        }
    }

    /// Requests shutdown. Repeated calls have no further effect.
    pub fn trigger(&self) {
        self.sender.send_replace(true);
    }

    /// Whether shutdown has been requested.
    pub fn is_triggered(&self) -> bool {
        *self.sender.borrow()
    }

    /// Completes once shutdown has been requested.
    pub async fn wait(&self) {
        let mut receiver = self.sender.subscribe();
        // `self` keeps the sender alive, so the only outcome is a triggered latch.
        let _ = receiver.wait_for(|triggered| *triggered).await;
    }
}

impl Default for Shutdown {
    fn default() -> Self {
        Self::new()
    }
}

/// Waits for Ctrl+C, SIGTERM on Unix, or, when `stdin_eof` is set, the
/// supervising process closing standard input; then triggers `shutdown`.
/// Returns early without triggering if `shutdown` is triggered elsewhere.
///
/// # Errors
///
/// Returns the I/O error if a signal handler or the standard-input watcher
/// cannot be installed.
pub async fn shutdown_on_signal(shutdown: Shutdown, stdin_eof: bool) -> io::Result<()> {
    tokio::select! {
        result = wait_for_shutdown_request(stdin_eof) => {
            shutdown.trigger();
            result
        }
        () = shutdown.wait() => Ok(()),
    }
}

async fn wait_for_shutdown_request(stdin_eof: bool) -> io::Result<()> {
    if !stdin_eof {
        return wait_for_signal().await;
    }
    let (sender, eof) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("stdin-shutdown".into())
        .spawn(move || {
            let result = io::copy(&mut io::stdin().lock(), &mut io::sink()).map(|_| ());
            let _ = sender.send(result);
        })?;
    tokio::select! {
        result = wait_for_signal() => result,
        result = eof => result.map_err(io::Error::other)?,
    }
}

async fn wait_for_signal() -> io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn trigger_releases_current_and_later_waiters() {
        let shutdown = Shutdown::new();
        assert!(!shutdown.is_triggered());
        let waiter = tokio::spawn({
            let shutdown = shutdown.clone();
            async move { shutdown.wait().await }
        });
        shutdown.clone().trigger();
        shutdown.trigger();
        assert!(waiter.await.is_ok());
        assert!(shutdown.is_triggered());
        shutdown.wait().await;
    }

    #[tokio::test]
    async fn signal_watcher_returns_when_triggered_elsewhere() -> io::Result<()> {
        let shutdown = Shutdown::new();
        shutdown.trigger();
        shutdown_on_signal(shutdown, false).await
    }
}
