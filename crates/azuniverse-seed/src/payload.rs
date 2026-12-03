use std::fmt;
use std::io;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;

use crate::path::read_contained;

/// Where one fixture's bytes come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadSource {
    /// Inline UTF-8 text, used as its bytes.
    Text(String),
    /// Inline standard base64 with padding.
    Base64(String),
    /// A `/`-separated path relative to the seed file's directory.
    File(String),
}

impl PayloadSource {
    /// Builds a source from optional `content`, `content_base64` and `file`
    /// fields, of which exactly one must be set.
    ///
    /// # Errors
    ///
    /// Returns [`PayloadError::AmbiguousSource`] when none or several are set.
    pub fn from_fields(
        content: Option<String>,
        content_base64: Option<String>,
        file: Option<String>,
    ) -> Result<Self, PayloadError> {
        match (content, content_base64, file) {
            (Some(text), None, None) => Ok(Self::Text(text)),
            (None, Some(encoded), None) => Ok(Self::Base64(encoded)),
            (None, None, Some(path)) => Ok(Self::File(path)),
            _ => Err(PayloadError::AmbiguousSource),
        }
    }
}

/// The TOML form of a payload: a table with exactly one of `content`,
/// `content_base64` or `file`. Products that keep these fields in their own
/// entry type use [`PayloadSource::from_fields`] instead.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PayloadSpec {
    /// Inline UTF-8 text.
    pub content: Option<String>,
    /// Inline standard base64.
    pub content_base64: Option<String>,
    /// Path relative to the seed file's directory.
    pub file: Option<String>,
}

impl PayloadSpec {
    /// The single source this spec names.
    ///
    /// # Errors
    ///
    /// Returns [`PayloadError::AmbiguousSource`] when none or several are set.
    pub fn into_source(self) -> Result<PayloadSource, PayloadError> {
        PayloadSource::from_fields(self.content, self.content_base64, self.file)
    }
}

/// Payload budgets. The defaults are Azuifer's: 4 MiB per payload, 16 MiB
/// in total and 1,024 payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadLimits {
    /// Largest single payload in bytes.
    pub max_payload_bytes: usize,
    /// Largest total of all payloads in bytes.
    pub max_total_bytes: usize,
    /// Most payloads, including empty ones.
    pub max_payloads: usize,
}

impl Default for PayloadLimits {
    fn default() -> Self {
        Self {
            max_payload_bytes: 4 * 1024 * 1024,
            max_total_bytes: 16 * 1024 * 1024,
            max_payloads: 1024,
        }
    }
}

/// Resolves payloads for one seed document, charging each against the
/// [`PayloadLimits`]. Files are read only from beneath `root`.
#[derive(Debug, Clone)]
pub struct PayloadReader {
    root: PathBuf,
    limits: PayloadLimits,
    bytes_left: usize,
    payloads_left: usize,
}

impl PayloadReader {
    /// A reader for files under `root`, normally the seed file's directory.
    pub fn new(root: impl Into<PathBuf>, limits: PayloadLimits) -> Self {
        Self {
            root: root.into(),
            limits,
            bytes_left: limits.max_total_bytes,
            payloads_left: limits.max_payloads,
        }
    }

    /// Reads one payload and charges it against the budgets.
    ///
    /// # Errors
    ///
    /// Returns [`PayloadError`] for invalid base64, an unsafe or escaping
    /// path, a link, a missing file, or an exceeded budget.
    pub fn read(&mut self, source: PayloadSource) -> Result<Vec<u8>, PayloadError> {
        let limit = self.bytes_left.min(self.limits.max_payload_bytes);
        let bytes = match source {
            PayloadSource::Text(text) => text.into_bytes(),
            PayloadSource::Base64(encoded) => {
                if base64::decoded_len_estimate(encoded.len()) > limit.saturating_add(2) {
                    return Err(PayloadError::TooLarge { limit });
                }
                STANDARD
                    .decode(encoded)
                    .map_err(|_| PayloadError::InvalidBase64)?
            }
            PayloadSource::File(path) => read_contained(&self.root, &path, limit)?,
        };
        if bytes.len() > limit {
            return Err(PayloadError::TooLarge { limit });
        }
        self.charge(bytes.len())?;
        Ok(bytes)
    }

    /// Charges a payload the product produced itself, such as a message body,
    /// against the same budgets.
    ///
    /// # Errors
    ///
    /// Returns [`PayloadError::TooManyPayloads`] or
    /// [`PayloadError::TotalExceeded`] when a budget is exhausted.
    pub fn charge(&mut self, length: usize) -> Result<(), PayloadError> {
        if self.payloads_left == 0 {
            return Err(PayloadError::TooManyPayloads {
                limit: self.limits.max_payloads,
            });
        }
        if length > self.bytes_left {
            return Err(PayloadError::TotalExceeded {
                limit: self.limits.max_total_bytes,
            });
        }
        self.payloads_left -= 1;
        self.bytes_left -= length;
        Ok(())
    }

    /// Bytes still available across all payloads.
    pub fn remaining_bytes(&self) -> usize {
        self.bytes_left
    }

    /// Payloads still available.
    pub fn remaining_payloads(&self) -> usize {
        self.payloads_left
    }
}

/// A payload was refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum PayloadError {
    /// Not exactly one of `content`, `content_base64` and `file` was set.
    AmbiguousSource,
    /// The inline base64 is invalid.
    InvalidBase64,
    /// The file path is absolute, traverses, or has a non-portable component.
    UnsafePath,
    /// A path component is a symbolic link or reparse point.
    Link,
    /// The file or one of its parents is not a regular file or directory.
    NotAFile,
    /// The resolved file is outside the seed directory.
    OutsideRoot,
    /// The payload exceeds the remaining per-payload limit.
    TooLarge {
        /// The limit in bytes.
        limit: usize,
    },
    /// The payloads together exceed the total limit.
    TotalExceeded {
        /// The limit in bytes.
        limit: usize,
    },
    /// There are more payloads than allowed.
    TooManyPayloads {
        /// The limit.
        limit: usize,
    },
    /// Reading the file failed.
    Io(io::Error),
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AmbiguousSource => f.write_str(
                "a fixture requires exactly one of `content`, `content_base64` and `file`",
            ),
            Self::InvalidBase64 => f.write_str("fixture `content_base64` is not valid base64"),
            Self::UnsafePath => {
                f.write_str("fixture file must be a portable relative path without traversal")
            }
            Self::Link => f.write_str("fixture file path contains a link"),
            Self::NotAFile => f.write_str("fixture source is not a regular file"),
            Self::OutsideRoot => f.write_str("fixture file is outside the configuration directory"),
            Self::TooLarge { limit } => {
                write!(
                    f,
                    "fixture exceeds the remaining size limit ({limit} bytes)"
                )
            }
            Self::TotalExceeded { limit } => write!(f, "fixture payloads exceed {limit} bytes"),
            Self::TooManyPayloads { limit } => {
                write!(f, "configuration exceeds {limit} data fixtures")
            }
            Self::Io(error) => write!(f, "could not read fixture file: {error}"),
        }
    }
}

impl std::error::Error for PayloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "payload_tests.rs"]
mod tests;
