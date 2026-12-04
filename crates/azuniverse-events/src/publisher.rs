use std::{future::Future, io, sync::Arc, time::Duration};

use azuniverse_clock::{Clock, tick};
use azuniverse_http::{BytesView, HttpClient, HttpError, Uri};
use layered::{Execute, Service, Stack};
use recoverable::{Recovery, RecoveryInfo};
use seatbelt::{ResilienceContext, retry::Retry, timeout::Timeout};
use thiserror::Error;
use tokio::sync::Semaphore;

use crate::{DeadLetterError, DeadLetterStore, Event};

const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;
const MAX_IN_FLIGHT: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct PublishOptions {
    pub max_payload_bytes: usize,
    pub attempt_timeout: Duration,
    pub total_timeout: Duration,
    pub retries: u32,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for PublishOptions {
    fn default() -> Self {
        Self {
            max_payload_bytes: MAX_PAYLOAD_BYTES,
            attempt_timeout: Duration::from_secs(3),
            total_timeout: Duration::from_secs(10),
            retries: 0,
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(1),
        }
    }
}

#[derive(Debug, Clone, Copy, Error)]
pub enum DeliveryFailure {
    #[error("endpoint returned HTTP {0}")]
    Status(u16),
    #[error("delivery timed out")]
    Timeout,
    #[error("outbound HTTP transport failed")]
    Transport,
}

#[derive(Debug, Error)]
pub enum PublishError {
    #[error(
        "endpoint must be an absolute HTTPS URI or a loopback HTTP URI without userinfo, query or fragment"
    )]
    InvalidEndpoint,
    #[error("publish options are outside supported bounds")]
    InvalidOptions,
    #[error("could not initialize outbound HTTP")]
    ClientSetup,
    #[error("too many event deliveries are in flight")]
    Busy,
    #[error("event exceeds the configured payload byte limit")]
    TooLarge,
    #[error("could not encode event JSON")]
    Encoding,
    #[error("delivery failed ({failure}); stored dead-letter record {slot}")]
    DeadLettered {
        failure: DeliveryFailure,
        slot: usize,
    },
    #[error("delivery failed ({failure}); could not store dead-letter record")]
    DeadLetter {
        failure: DeliveryFailure,
        #[source]
        source: DeadLetterError,
    },
}

pub trait EventPublisher: Send + Sync {
    fn publish(&self, event: &Event) -> impl Future<Output = Result<(), PublishError>> + Send;
}

/// POSTs to one trusted, explicitly configured destination. Retries are opt-in
/// because a receiver may have accepted an event before a failure is reported.
pub struct HttpPublisher {
    endpoint: Uri,
    client: HttpClient,
    timers: tick::Clock,
    clock: Arc<dyn Clock>,
    options: PublishOptions,
    dead_letters: DeadLetterStore,
    in_flight: Arc<Semaphore>,
}

impl HttpPublisher {
    /// Construct at startup. The caller must enforce destination policy if configuration
    /// is untrusted; HTTPS alone does not restrict which hosts the client can reach.
    pub fn new(
        endpoint: &str,
        timers: tick::Clock,
        clock: Arc<dyn Clock>,
        options: PublishOptions,
        dead_letters: DeadLetterStore,
    ) -> Result<Self, PublishError> {
        if options.max_payload_bytes == 0
            || options.max_payload_bytes > MAX_PAYLOAD_BYTES
            || options.attempt_timeout.is_zero()
            || options.attempt_timeout > options.total_timeout
            || options.total_timeout > Duration::from_secs(60)
            || options.retries > 10
            || options.initial_backoff > options.max_backoff
            || options.max_backoff > options.total_timeout
        {
            return Err(PublishError::InvalidOptions);
        }
        let endpoint = parse_endpoint(endpoint)?;
        let client = azuniverse_http::client(&timers, options.attempt_timeout)
            .map_err(|_| PublishError::ClientSetup)?;
        Ok(Self {
            endpoint,
            client,
            timers,
            clock,
            options,
            dead_letters,
            in_flight: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
        })
    }

    async fn deliver(
        &self,
        body: BytesView,
        content_type: &'static str,
    ) -> Result<(), AttemptError> {
        let context = ResilienceContext::new(&self.timers);
        let once = Execute::new(
            move |(client, uri, body): (HttpClient, Uri, BytesView)| async move {
                let response = client
                    .post(uri)
                    .header("content-type", content_type)
                    .bytes(body)
                    .fetch()
                    .await
                    .map_err(AttemptError::Transport)?;
                let status = response.status();
                if status.is_success() {
                    Ok(())
                } else {
                    Err(AttemptError::Status(status))
                }
            },
        );
        (
            Timeout::layer("event_publish_budget", &context)
                .timeout(self.options.total_timeout)
                .timeout_error(|_| AttemptError::Timeout),
            Retry::layer("event_publish_retry", &context)
                .clone_input()
                .max_retry_attempts(self.options.retries)
                .base_delay(self.options.initial_backoff)
                .max_delay(self.options.max_backoff)
                .use_jitter(false)
                .recovery_with(|result: &Result<(), AttemptError>, _| {
                    result
                        .as_ref()
                        .err()
                        .map_or_else(RecoveryInfo::never, Recovery::recovery)
                }),
            Timeout::layer("event_publish_attempt", &context)
                .timeout(self.options.attempt_timeout)
                .timeout_error(|_| AttemptError::Timeout),
            once,
        )
            .into_service()
            .execute((self.client.clone(), self.endpoint.clone(), body))
            .await
    }
}

impl EventPublisher for HttpPublisher {
    async fn publish(&self, event: &Event) -> Result<(), PublishError> {
        let permit = self
            .in_flight
            .clone()
            .try_acquire_owned()
            .map_err(|_| PublishError::Busy)?;
        let (body, content_type) = encode(event, self.options.max_payload_bytes)?;
        let failure = match self.deliver(body, content_type).await {
            Ok(()) => return Ok(()),
            Err(error) => error.failure(),
        };
        let store = self.dead_letters.clone();
        let schema = event.schema();
        let failed_at = self.clock.now_millis();
        let result = anyspawn::Spawner::new_tokio(None)
            .spawn_blocking(move || {
                let _permit = permit;
                store.record(schema, failed_at, failure)
            })
            .await
            .map_err(DeadLetterError::Worker)
            .and_then(|result| result);
        match result {
            Ok(slot) => Err(PublishError::DeadLettered { failure, slot }),
            Err(source) => Err(PublishError::DeadLetter { failure, source }),
        }
    }
}

fn parse_endpoint(endpoint: &str) -> Result<Uri, PublishError> {
    if endpoint.contains(['?', '#', '@']) {
        return Err(PublishError::InvalidEndpoint);
    }
    let parsed = endpoint
        .parse::<http::Uri>()
        .map_err(|_| PublishError::InvalidEndpoint)?;
    let host = parsed
        .host()
        .filter(|s| !s.is_empty())
        .ok_or(PublishError::InvalidEndpoint)?;
    match parsed.scheme_str() {
        Some("https") => {}
        Some("http")
            if host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback()) => {}
        _ => return Err(PublishError::InvalidEndpoint),
    }
    Uri::try_from(parsed).map_err(|_| PublishError::InvalidEndpoint)
}

enum AttemptError {
    Status(http::StatusCode),
    Timeout,
    Transport(HttpError),
}

impl AttemptError {
    fn failure(&self) -> DeliveryFailure {
        match self {
            Self::Status(status) => DeliveryFailure::Status(status.as_u16()),
            Self::Timeout => DeliveryFailure::Timeout,
            Self::Transport(_) => DeliveryFailure::Transport,
        }
    }
}

impl Recovery for AttemptError {
    fn recovery(&self) -> RecoveryInfo {
        match self {
            Self::Status(status) if status.is_server_error() || status.as_u16() == 429 => {
                RecoveryInfo::retry()
            }
            Self::Timeout => RecoveryInfo::retry(),
            Self::Transport(error) => error.recovery(),
            _ => RecoveryInfo::never(),
        }
    }
}

fn encode(event: &Event, limit: usize) -> Result<(BytesView, &'static str), PublishError> {
    let mut buffer = CappedBuffer {
        bytes: Vec::new(),
        limit,
        overflow: false,
    };
    let (result, content_type) = match event {
        Event::EventGrid(event) => (
            serde_json::to_writer(&mut buffer, &[event]),
            "application/json",
        ),
        Event::CloudEvents(event) => (
            serde_json::to_writer(&mut buffer, event),
            "application/cloudevents+json",
        ),
    };
    result.map_err(|_| {
        if buffer.overflow {
            PublishError::TooLarge
        } else {
            PublishError::Encoding
        }
    })?;
    Ok((BytesView::from(buffer.bytes), content_type))
}

struct CappedBuffer {
    bytes: Vec<u8>,
    limit: usize,
    overflow: bool,
}

impl io::Write for CappedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.limit - self.bytes.len() {
            self.overflow = true;
            return Err(io::Error::other("event exceeds payload limit"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
