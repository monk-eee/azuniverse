use std::{error::Error, fmt};

use serde::{Deserialize, Serialize};

pub const MAX_DELAY_MS: u64 = 30_000;
pub const MAX_RETRY_AFTER_SECS: u64 = 86_400;
const MAX_SCOPE_BYTES: usize = 128;
const MAX_PATH_PREFIX_BYTES: usize = 1024;
const MAX_ERROR_CODE_BYTES: usize = 64;
const MAX_MESSAGE_BYTES: usize = 512;

/// Fault rule supplied by a caller. Missing scope fields match any value.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuleSpec {
    /// Case-insensitive service label; surrounding configuration whitespace is ignored.
    pub service: Option<String>,
    /// Normalized to uppercase at configuration time; matched exactly on requests.
    pub method: Option<String>,
    /// Case-sensitive prefix of the caller-provided request path.
    pub path_prefix: Option<String>,
    /// Number of successful matches before expiry; `None` is unlimited.
    pub remaining: Option<u32>,
    /// Integer percentage from 0 to 100 inclusive; omitted means 100.
    pub percent: Option<u8>,
    pub status: Option<u16>,
    pub error_code: Option<String>,
    pub message: Option<String>,
    pub retry_after_secs: Option<u64>,
    pub delay_ms: u64,
    /// Request a reset instead of returning a status response. Can be combined with delay.
    pub reset: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Action {
    pub delay_ms: u64,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Continue,
    Respond(FaultSpec),
    ResetConnection,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FaultSpec {
    pub status: u16,
    pub error_code: String,
    pub message: String,
    pub retry_after_secs: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleError {
    InvalidService,
    InvalidMethod,
    InvalidPathPrefix,
    ZeroRemaining,
    InvalidPercent,
    InvalidStatus,
    InvalidErrorCode,
    InvalidMessage,
    RetryAfterTooLong,
    DelayTooLong,
    ResponseFieldsRequireStatus,
    ResetWithStatus,
    MissingAction,
}

impl fmt::Display for RuleError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidService => write!(
                out,
                "service must be nonempty, free of controls and at most {MAX_SCOPE_BYTES} bytes"
            ),
            Self::InvalidMethod => write!(
                out,
                "method must be a nonempty token of at most {MAX_SCOPE_BYTES} bytes"
            ),
            Self::InvalidPathPrefix => write!(
                out,
                "path_prefix must start with '/' and be at most {MAX_PATH_PREFIX_BYTES} bytes"
            ),
            Self::ZeroRemaining => out.write_str("remaining must be at least 1"),
            Self::InvalidPercent => out.write_str("percent must be 0..=100"),
            Self::InvalidStatus => out.write_str("status must be 400..=599"),
            Self::InvalidErrorCode => write!(
                out,
                "error_code must be 1..={MAX_ERROR_CODE_BYTES} ASCII alphanumeric characters"
            ),
            Self::InvalidMessage => write!(
                out,
                "message must be nonempty and at most {MAX_MESSAGE_BYTES} bytes"
            ),
            Self::RetryAfterTooLong => write!(
                out,
                "retry_after_secs must be at most {MAX_RETRY_AFTER_SECS}"
            ),
            Self::DelayTooLong => write!(out, "delay_ms must be at most {MAX_DELAY_MS}"),
            Self::ResponseFieldsRequireStatus => out.write_str("response metadata requires status"),
            Self::ResetWithStatus => out.write_str("reset and status are mutually exclusive"),
            Self::MissingAction => {
                out.write_str("rule must set status, reset, or a positive delay_ms")
            }
        }
    }
}

impl Error for RuleError {}

impl RuleSpec {
    pub(crate) fn normalize(&mut self) -> Result<(), RuleError> {
        if let Some(service) = &mut self.service {
            let value = service.trim();
            if value.is_empty()
                || value.len() > MAX_SCOPE_BYTES
                || value.chars().any(char::is_control)
            {
                return Err(RuleError::InvalidService);
            }
            *service = value.to_ascii_lowercase();
        }
        if let Some(method) = &mut self.method {
            let value = method.trim();
            if value.is_empty()
                || value.len() > MAX_SCOPE_BYTES
                || !value.bytes().all(is_token_byte)
            {
                return Err(RuleError::InvalidMethod);
            }
            *method = value.to_ascii_uppercase();
        }
        if self
            .path_prefix
            .as_ref()
            .is_some_and(|path| !path.starts_with('/') || path.len() > MAX_PATH_PREFIX_BYTES)
        {
            return Err(RuleError::InvalidPathPrefix);
        }
        if self.remaining == Some(0) {
            return Err(RuleError::ZeroRemaining);
        }
        if self.percent.is_some_and(|percent| percent > 100) {
            return Err(RuleError::InvalidPercent);
        }
        if self.delay_ms > MAX_DELAY_MS {
            return Err(RuleError::DelayTooLong);
        }
        if let Some(status) = self.status {
            if !(400..=599).contains(&status) {
                return Err(RuleError::InvalidStatus);
            }
            if self.reset {
                return Err(RuleError::ResetWithStatus);
            }
            if self.error_code.as_ref().is_some_and(|code| {
                code.is_empty()
                    || code.len() > MAX_ERROR_CODE_BYTES
                    || !code.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }) {
                return Err(RuleError::InvalidErrorCode);
            }
            if self
                .message
                .as_ref()
                .is_some_and(|message| message.is_empty() || message.len() > MAX_MESSAGE_BYTES)
            {
                return Err(RuleError::InvalidMessage);
            }
            if self
                .retry_after_secs
                .is_some_and(|seconds| seconds > MAX_RETRY_AFTER_SECS)
            {
                return Err(RuleError::RetryAfterTooLong);
            }
        } else if self.error_code.is_some()
            || self.message.is_some()
            || self.retry_after_secs.is_some()
        {
            return Err(RuleError::ResponseFieldsRequireStatus);
        } else if !self.reset && self.delay_ms == 0 {
            return Err(RuleError::MissingAction);
        }
        for value in [
            &mut self.path_prefix,
            &mut self.error_code,
            &mut self.message,
        ] {
            if let Some(text) = value.take() {
                *value = Some(text.into_boxed_str().into_string());
            }
        }
        Ok(())
    }

    pub(crate) fn matches(&self, service: &str, method: &str, path: &str) -> bool {
        self.service
            .as_deref()
            .is_none_or(|value| value.eq_ignore_ascii_case(service))
            && self.method.as_deref().is_none_or(|value| value == method)
            && self
                .path_prefix
                .as_deref()
                .is_none_or(|prefix| path.starts_with(prefix))
    }

    pub(crate) fn action(&self) -> Action {
        let outcome = if self.reset {
            Outcome::ResetConnection
        } else if let Some(status) = self.status {
            let (code, message) = default_response(status);
            Outcome::Respond(FaultSpec {
                status,
                error_code: self.error_code.clone().unwrap_or_else(|| code.to_owned()),
                message: self.message.clone().unwrap_or_else(|| message.to_owned()),
                retry_after_secs: self.retry_after_secs,
            })
        } else {
            Outcome::Continue
        };
        Action {
            delay_ms: self.delay_ms,
            outcome,
        }
    }
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn default_response(status: u16) -> (&'static str, &'static str) {
    match status {
        408 | 504 => (
            "OperationTimedOut",
            "The operation could not be completed within the permitted time.",
        ),
        429 | 503 => ("ServerBusy", "The server is busy."),
        500 => (
            "InternalError",
            "The server encountered an internal error. Please retry the request.",
        ),
        _ => (
            "InjectedFault",
            "A configured test fault was injected for this request.",
        ),
    }
}
