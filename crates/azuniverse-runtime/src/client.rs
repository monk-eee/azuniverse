use std::fmt;
use std::io::{self, Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::time::Duration;

/// Largest admin response body read, so a misbehaving peer cannot exhaust memory.
pub const MAX_ADMIN_RESPONSE_BYTES: u64 = 1024 * 1024;

const TIMEOUT: Duration = Duration::from_secs(3);

/// A response from a running instance's admin listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response body.
    pub body: String,
}

/// Sends a blocking `GET path` to an `http://host:port` admin URL, as the
/// `status` command does. Uses HTTP/1.0 with a three-second timeout.
///
/// # Errors
///
/// Returns [`ClientError`] for an invalid URL, a network failure, or a
/// malformed or oversized response.
pub fn admin_get(admin_url: &str, path: &str) -> Result<AdminResponse, ClientError> {
    let authority = admin_url
        .strip_prefix("http://")
        .ok_or(ClientError::InvalidUrl)?
        .trim_end_matches('/');
    let target = if authority.contains(':') {
        authority.to_owned()
    } else {
        format!("{authority}:80")
    };
    let address = target
        .to_socket_addrs()
        .map_err(|_| ClientError::InvalidUrl)?
        .next()
        .ok_or(ClientError::InvalidUrl)?;
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    write!(
        stream,
        "GET {path} HTTP/1.0\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
    )?;
    let mut raw = Vec::new();
    stream
        .take(MAX_ADMIN_RESPONSE_BYTES + 1)
        .read_to_end(&mut raw)?;
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > MAX_ADMIN_RESPONSE_BYTES {
        return Err(ClientError::TooLarge);
    }
    let response = String::from_utf8(raw).map_err(|_| ClientError::Malformed)?;
    let (head, body) = response
        .split_once("\r\n\r\n")
        .ok_or(ClientError::Malformed)?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or(ClientError::Malformed)?;
    Ok(AdminResponse {
        status,
        body: body.to_owned(),
    })
}

/// Formats an uptime as `42s`, `3m 7s` or `2h 0m 5s`.
pub fn format_uptime(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m {seconds}s"),
        _ => format!("{hours}h {minutes}m {seconds}s"),
    }
}

/// An admin request failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum ClientError {
    /// The URL is not `http://host[:port]` or does not resolve.
    InvalidUrl,
    /// Connecting, writing or reading failed.
    Io(io::Error),
    /// The response is not a well-formed HTTP response.
    Malformed,
    /// The response exceeds [`MAX_ADMIN_RESPONSE_BYTES`].
    TooLarge,
}

impl From<io::Error> for ClientError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("the admin URL must be http://host[:port]"),
            Self::Io(error) => write!(f, "admin request failed: {error}"),
            Self::Malformed => f.write_str("malformed admin response"),
            Self::TooLarge => f.write_str("admin response is too large"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_uses_the_largest_needed_unit() {
        assert_eq!(format_uptime(0), "0s");
        assert_eq!(format_uptime(59), "59s");
        assert_eq!(format_uptime(60), "1m 0s");
        assert_eq!(format_uptime(3_599), "59m 59s");
        assert_eq!(format_uptime(3_600), "1h 0m 0s");
        assert_eq!(format_uptime(90_061), "25h 1m 1s");
    }

    #[test]
    fn non_http_urls_are_rejected_before_connecting() {
        for url in ["https://127.0.0.1:1", "127.0.0.1:1", ""] {
            assert!(
                matches!(admin_get(url, "/healthz"), Err(ClientError::InvalidUrl)),
                "{url}"
            );
        }
    }
}
