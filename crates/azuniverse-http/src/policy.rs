//! Adapted from Azuifer's bounded JWKS fetch at `50c873c`.

use std::{error::Error, fmt, pin::pin, time::Duration};

use futures_util::TryStreamExt;
use http::{StatusCode, header::CONTENT_LENGTH};
use layered::{Execute, Service, Stack};
use recoverable::{Recovery, RecoveryInfo};
use seatbelt::{ResilienceContext, retry::Retry, timeout::Timeout};
use tick::Clock;

use crate::{HttpClient, HttpError, HttpResponse, Uri};

#[derive(Debug)]
pub enum GetError {
    InvalidPolicy,
    Transport(HttpError),
    Status(StatusCode),
    Timeout,
    TooLarge,
}

impl fmt::Display for GetError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPolicy => out.write_str("outbound GET policy is outside supported bounds"),
            Self::Transport(_) => out.write_str("outbound HTTP transport failed"),
            Self::Status(status) => write!(out, "outbound HTTP returned {status}"),
            Self::Timeout => out.write_str("outbound GET timed out"),
            Self::TooLarge => out.write_str("outbound response exceeds the byte limit"),
        }
    }
}

impl Error for GetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            _ => None,
        }
    }
}

impl Recovery for GetError {
    fn recovery(&self) -> RecoveryInfo {
        match self {
            Self::Transport(error) => error.recovery(),
            Self::Timeout => RecoveryInfo::retry(),
            Self::Status(status)
                if status.is_server_error() || *status == StatusCode::TOO_MANY_REQUESTS =>
            {
                RecoveryInfo::retry()
            }
            _ => RecoveryInfo::never(),
        }
    }
}

/// Bounded policy for idempotent GETs. The total budget includes delays and body reads.
#[derive(Debug, Clone)]
pub struct GetPolicy {
    max_bytes: usize,
    attempt_timeout: Duration,
    total_timeout: Duration,
    retries: u32,
    retry_base_delay: Duration,
    retry_max_delay: Duration,
}

impl GetPolicy {
    pub fn new(
        max_bytes: usize,
        attempt_timeout: Duration,
        total_timeout: Duration,
    ) -> Result<Self, GetError> {
        if max_bytes == 0
            || max_bytes > 64 * 1024 * 1024
            || attempt_timeout.is_zero()
            || attempt_timeout > total_timeout
            || total_timeout > Duration::from_secs(86_400)
        {
            return Err(GetError::InvalidPolicy);
        }
        Ok(Self {
            max_bytes,
            attempt_timeout,
            total_timeout,
            retries: 0,
            retry_base_delay: Duration::ZERO,
            retry_max_delay: Duration::ZERO,
        })
    }

    /// Opt in to retrying transient failures with a fixed maximum delay.
    /// Permanent statuses and oversized bodies are not retried.
    pub fn with_retries(mut self, count: u32, delay: Duration) -> Result<Self, GetError> {
        if count > 10 || delay > self.total_timeout {
            return Err(GetError::InvalidPolicy);
        }
        self.retries = count;
        self.retry_base_delay = delay;
        self.retry_max_delay = delay;
        Ok(self)
    }

    /// Opt in to retrying transient failures with capped exponential backoff.
    /// `base_delay` must be non-zero, at most `max_delay`, and `max_delay` must
    /// fit within the total timeout.
    pub fn with_exponential_backoff(
        mut self,
        count: u32,
        base_delay: Duration,
        max_delay: Duration,
    ) -> Result<Self, GetError> {
        if count > 10
            || base_delay.is_zero()
            || base_delay > max_delay
            || max_delay > self.total_timeout
        {
            return Err(GetError::InvalidPolicy);
        }
        self.retries = count;
        self.retry_base_delay = base_delay;
        self.retry_max_delay = max_delay;
        Ok(self)
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn attempt_timeout(&self) -> Duration {
        self.attempt_timeout
    }

    pub fn total_timeout(&self) -> Duration {
        self.total_timeout
    }

    pub fn retries(&self) -> u32 {
        self.retries
    }

    pub fn retry_base_delay(&self) -> Duration {
        self.retry_base_delay
    }

    pub fn retry_max_delay(&self) -> Duration {
        self.retry_max_delay
    }

    pub async fn get(
        &self,
        client: &HttpClient,
        uri: Uri,
        clock: &Clock,
    ) -> Result<Vec<u8>, GetError> {
        let context = ResilienceContext::new(clock);
        let max_bytes = self.max_bytes;
        let once = Execute::new(move |(client, uri): (HttpClient, Uri)| async move {
            let response = client.get(uri).fetch().await.map_err(GetError::Transport)?;
            if !response.status().is_success() {
                return Err(GetError::Status(response.status()));
            }
            read_limited(response, max_bytes).await
        });
        (
            Timeout::layer("outbound_get_budget", &context)
                .timeout(self.total_timeout)
                .timeout_error(|_| GetError::Timeout),
            Retry::layer("outbound_get_retry", &context)
                .clone_input()
                .max_retry_attempts(self.retries)
                .base_delay(self.retry_base_delay)
                .max_delay(self.retry_max_delay)
                .recovery_with(|result: &Result<Vec<u8>, GetError>, _| {
                    result
                        .as_ref()
                        .err()
                        .map_or_else(RecoveryInfo::never, Recovery::recovery)
                }),
            Timeout::layer("outbound_get_attempt", &context)
                .timeout(self.attempt_timeout)
                .timeout_error(|_| GetError::Timeout),
            once,
        )
            .into_service()
            .execute((client.clone(), uri))
            .await
    }
}

async fn read_limited(response: HttpResponse, max_bytes: usize) -> Result<Vec<u8>, GetError> {
    let advertised = response.body().content_length().or_else(|| {
        response
            .headers()
            .get(CONTENT_LENGTH)?
            .to_str()
            .ok()?
            .parse()
            .ok()
    });
    if advertised.is_some_and(|length| length > max_bytes as u64) {
        return Err(GetError::TooLarge);
    }
    let mut bytes = Vec::new();
    let mut body = pin!(response.into_body().into_stream());
    while let Some(chunk) = body.try_next().await.map_err(GetError::Transport)? {
        if chunk.len() > max_bytes - bytes.len() {
            return Err(GetError::TooLarge);
        }
        for (slice, _) in chunk.slices() {
            bytes.extend_from_slice(slice);
        }
    }
    Ok(bytes)
}
