use std::{error::Error, fmt, num::NonZeroU64, num::NonZeroU128, str::FromStr};

use uuid::Uuid;

/// A non-nil UUID for `x-ms-request-id`, displayed in Azuifer's compact form.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RequestId(Uuid);

impl RequestId {
    #[expect(
        clippy::disallowed_methods,
        reason = "request IDs are unique, not reproducible: Azure clients only echo them"
    )]
    pub fn new_v4() -> Self {
        Self(Uuid::new_v4())
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.simple().fmt(out)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestIdError {
    InvalidUuid,
    NilUuid,
}

impl fmt::Display for RequestIdError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidUuid => "expected a compact or hyphenated UUID",
            Self::NilUuid => "request UUID cannot be nil",
        })
    }
}

impl Error for RequestIdError {}

impl FromStr for RequestId {
    type Err = RequestIdError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        if !matches!(input.len(), 32 | 36) {
            return Err(RequestIdError::InvalidUuid);
        }
        let id = Uuid::parse_str(input).map_err(|_| RequestIdError::InvalidUuid)?;
        if id.is_nil() {
            return Err(RequestIdError::NilUuid);
        }
        Ok(Self(id))
    }
}

/// An opaque, case-preserving `x-ms-client-request-id` header value.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct ClientRequestId(String);

impl ClientRequestId {
    pub const MAX_LEN: usize = 1024;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ClientRequestId {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.as_str())
    }
}

impl fmt::Debug for ClientRequestId {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("ClientRequestId(..)")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientRequestIdError {
    Empty,
    TooLong,
    InvalidHeaderValue,
}

impl fmt::Display for ClientRequestIdError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Empty => "client request ID cannot be empty",
            Self::TooLong => "client request ID exceeds 1024 bytes",
            Self::InvalidHeaderValue => {
                "client request ID must be printable ASCII without outer spaces"
            }
        })
    }
}

impl Error for ClientRequestIdError {}

impl FromStr for ClientRequestId {
    type Err = ClientRequestIdError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        if input.is_empty() {
            return Err(ClientRequestIdError::Empty);
        }
        if input.len() > Self::MAX_LEN {
            return Err(ClientRequestIdError::TooLong);
        }
        if input.starts_with(' ')
            || input.ends_with(' ')
            || !input.bytes().all(|byte| matches!(byte, b' '..=b'~'))
        {
            return Err(ClientRequestIdError::InvalidHeaderValue);
        }
        Ok(Self(input.to_owned()))
    }
}

/// A W3C version-00 trace context. Unknown flag bits are preserved.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Traceparent {
    trace_id: NonZeroU128,
    parent_id: NonZeroU64,
    flags: u8,
}

impl Traceparent {
    /// Generates a new trace and its first span.
    #[expect(
        clippy::disallowed_methods,
        reason = "W3C trace IDs must be random and unique across processes"
    )]
    pub fn new_root(flags: u8) -> Self {
        let trace_id = loop {
            if let Some(id) = NonZeroU128::new(Uuid::new_v4().as_u128()) {
                break id;
            }
        };
        Self {
            trace_id,
            parent_id: new_span_id(None),
            flags,
        }
    }

    /// Generates an outgoing context for a new span in the same trace.
    #[must_use]
    pub fn child(self) -> Self {
        Self {
            parent_id: new_span_id(Some(self.parent_id)),
            ..self
        }
    }

    pub fn trace_id(self) -> NonZeroU128 {
        self.trace_id
    }

    pub fn parent_id(self) -> NonZeroU64 {
        self.parent_id
    }

    pub fn flags(self) -> u8 {
        self.flags
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "W3C span IDs must be random and unique across processes"
)]
fn new_span_id(previous: Option<NonZeroU64>) -> NonZeroU64 {
    loop {
        let (high, low) = Uuid::new_v4().as_u64_pair();
        // The fixed UUID bits are in different positions in each half.
        if let Some(id) = NonZeroU64::new(high ^ low)
            && Some(id) != previous
        {
            return id;
        }
    }
}

impl fmt::Display for Traceparent {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "00-{:032x}-{:016x}-{:02x}",
            self.trace_id, self.parent_id, self.flags
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TraceparentError {
    InvalidFormat,
    UnsupportedVersion,
    ZeroTraceId,
    ZeroParentId,
}

impl fmt::Display for TraceparentError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidFormat => "traceparent must be four fixed-width lowercase hex fields",
            Self::UnsupportedVersion => "only traceparent version 00 is supported",
            Self::ZeroTraceId => "traceparent trace ID cannot be zero",
            Self::ZeroParentId => "traceparent parent ID cannot be zero",
        })
    }
}

impl Error for TraceparentError {}

impl FromStr for Traceparent {
    type Err = TraceparentError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let mut fields = input.split('-');
        let version = hex_field(fields.next(), 2)?;
        if version != "00" {
            return Err(TraceparentError::UnsupportedVersion);
        }
        let trace_id = hex_field(fields.next(), 32)?;
        let parent_id = hex_field(fields.next(), 16)?;
        let flags = hex_field(fields.next(), 2)?;
        if fields.next().is_some() {
            return Err(TraceparentError::InvalidFormat);
        }
        let trace_id =
            u128::from_str_radix(trace_id, 16).map_err(|_| TraceparentError::InvalidFormat)?;
        let parent_id =
            u64::from_str_radix(parent_id, 16).map_err(|_| TraceparentError::InvalidFormat)?;
        let flags = u8::from_str_radix(flags, 16).map_err(|_| TraceparentError::InvalidFormat)?;
        Ok(Self {
            trace_id: NonZeroU128::new(trace_id).ok_or(TraceparentError::ZeroTraceId)?,
            parent_id: NonZeroU64::new(parent_id).ok_or(TraceparentError::ZeroParentId)?,
            flags,
        })
    }
}

fn hex_field(field: Option<&str>, len: usize) -> Result<&str, TraceparentError> {
    field
        .filter(|field| {
            field.len() == len
                && field
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or(TraceparentError::InvalidFormat)
}
