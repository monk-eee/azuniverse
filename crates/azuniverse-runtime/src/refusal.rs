//! Lets a caller see why its request was refused.

use std::future::poll_fn;
use std::pin::pin;
use std::time::Duration;

use hyper::body::{Body, Buf as _};

/// How much of a refused body is read before giving up.
const LIMIT: usize = 1024 * 1024;
/// How long a refused caller has to finish sending its body.
const PATIENCE: Duration = Duration::from_secs(2);

/// Reads and drops the body of a request that is about to be refused.
///
/// Closing a connection with unread data resets it on Windows, and the caller
/// then sees a network error instead of the reply. Call this before answering a
/// request whose body nothing has read. It stops after 1 MiB or two seconds, so
/// a caller that never sends its body can't delay a clean shutdown.
///
/// # Panics
///
/// Panics outside a Tokio runtime with time enabled. [`crate::boot`] provides one.
pub async fn discard_body<B: Body>(body: B) {
    let read = async {
        let mut body = pin!(body);
        let mut left = LIMIT;
        while let Some(Ok(frame)) = poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
            let size = frame.data_ref().map_or(0, |data| data.remaining());
            let Some(rest) = left.checked_sub(size) else {
                return;
            };
            left = rest;
        }
    };
    let _ = tokio::time::timeout(PATIENCE, read).await;
}
