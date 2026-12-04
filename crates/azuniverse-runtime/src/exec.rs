//! The execution seam, extracted from Azuifer v0.4.0's
//! `azuifer-core/src/exec.rs` (ADR-0078 Phase 1).
//!
//! Products spawn tasks and offload blocking work through these functions
//! instead of naming a runtime, so their own crates need no direct `tokio`
//! spawning dependency. Spawning goes through Microsoft Oxidizer's
//! [`anyspawn::Spawner`], bound to whatever Tokio runtime is current at the
//! call (including the one [`crate::boot::block_on`] provides).

use std::future::Future;

pub use anyspawn::{JoinError, JoinHandle, Spawner};

/// A spawner for the runtime that is current when it spawns.
pub fn spawner() -> Spawner {
    Spawner::new_tokio(None)
}

/// Runs `work` as a task. Dropping the handle lets it run to completion.
pub fn spawn<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> JoinHandle<T> {
    spawner().spawn(work)
}

/// Runs blocking `work` (SQLite, the file system) off the async threads.
pub fn spawn_blocking<T, F>(work: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    spawner().spawn_blocking(work)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blocking_work_returns_its_value_and_a_panic_becomes_an_error() -> Result<(), JoinError>
    {
        assert_eq!(spawn_blocking(|| 6 * 7).await?, 42);
        let failed =
            spawn_blocking(|| -> u8 { std::panic::resume_unwind(Box::new("expected")) }).await;
        assert!(failed.is_err_and(|error| error.is_panic()));
        Ok(())
    }

    #[tokio::test]
    async fn a_dropped_handle_leaves_the_task_running()
    -> Result<(), tokio::sync::oneshot::error::RecvError> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        drop(spawn(async move {
            tokio::task::yield_now().await;
            let _ = sender.send(7);
        }));
        assert_eq!(receiver.await?, 7);
        Ok(())
    }
}
