use std::fmt;
use std::io::{self, Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::time::Duration;

use crate::AdminToken;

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

/// Sends a blocking `GET path` to an `http://host:port` admin URL without a
/// token, as a readiness check does. Only `/healthz` and `/readyz` answer it;
/// use [`AdminClient`] for every other route. Uses HTTP/1.0 with a
/// three-second timeout.
///
/// # Errors
///
/// Returns [`ClientError`] for an invalid URL, a network failure, or a
/// malformed or oversized response.
pub fn admin_get(admin_url: &str, path: &str) -> Result<AdminResponse, ClientError> {
    admin_request(admin_url, "GET", path, None, false, b"")
}

/// A blocking client for one product's admin API that sends its token, as the
/// `status` command does. Get one from
/// [`RuntimeConfig::admin_client`](crate::RuntimeConfig::admin_client).
#[derive(Clone, Debug)]
pub struct AdminClient {
    url: String,
    token: Option<AdminToken>,
}

impl AdminClient {
    /// A client for `url` that sends `token` when there is one.
    pub fn new(url: impl Into<String>, token: Option<AdminToken>) -> Self {
        Self {
            url: url.into(),
            token,
        }
    }

    /// The admin URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Whether the client has a token to send.
    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// Sends `GET path`.
    ///
    /// # Errors
    ///
    /// As [`admin_get`].
    pub fn get(&self, path: &str) -> Result<AdminResponse, ClientError> {
        self.send("GET", path, b"")
    }

    /// Sends `method path` with `body`.
    ///
    /// # Errors
    ///
    /// As [`admin_get`].
    pub fn send(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<AdminResponse, ClientError> {
        admin_request(&self.url, method, path, self.token.as_ref(), false, body)
    }

    /// Sends a JSON control-plane request with the mutation header.
    ///
    /// # Errors
    ///
    /// As [`admin_get`].
    pub fn send_json(
        &self,
        method: &str,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<AdminResponse, ClientError> {
        admin_request(
            &self.url,
            method,
            path,
            self.token.as_ref(),
            true,
            body.to_string().as_bytes(),
        )
    }
}

fn admin_request(
    admin_url: &str,
    method: &str,
    path: &str,
    token: Option<&AdminToken>,
    json: bool,
    body: &[u8],
) -> Result<AdminResponse, ClientError> {
    let authority = admin_url
        .strip_prefix("http://")
        .ok_or(ClientError::InvalidUrl)?
        .trim_end_matches('/');
    if !admin_url.parse::<hyper::Uri>().is_ok_and(|uri| {
        uri.authority()
            .is_some_and(|value| value.as_str() == authority)
            && uri.path() == "/"
            && uri.query().is_none()
    }) || authority.contains('@')
        || method.parse::<hyper::Method>().is_err()
        || !path.starts_with('/')
        || path.contains('#')
        || !path.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(ClientError::InvalidUrl);
    }
    let target = if crate::admin_access::split_host_port(authority)
        .is_some_and(|(_, port)| port.is_some())
    {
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
    let mut request =
        format!("{method} {path} HTTP/1.0\r\nHost: {authority}\r\nConnection: close\r\n");
    if let Some(token) = token {
        request.push_str(&format!("Authorization: {}\r\n", token.bearer()));
    }
    if json {
        request.push_str("Content-Type: application/json\r\nX-Azuniverse-UI: 1\r\n");
    }
    if !body.is_empty() || method != "GET" {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    stream.write_all(body)?;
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
    use std::error::Error as _;
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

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

    #[test]
    fn admin_get_enforces_exact_max_response_bytes_boundary() -> TestResult {
        assert_eq!(MAX_ADMIN_RESPONSE_BYTES, 1_048_576);
        let head = b"HTTP/1.0 200 OK\r\n\r\n";
        let max_len = usize::try_from(MAX_ADMIN_RESPONSE_BYTES)?;
        let exact_body_len = max_len - head.len();

        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let url = format!("http://{}", listener.local_addr()?);
        let server = thread::spawn(move || -> io::Result<()> {
            for extra in [0usize, 1usize] {
                let (mut stream, _) = listener.accept()?;
                let mut req = Vec::new();
                let mut chunk = [0u8; 512];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let read = stream.read(&mut chunk)?;
                    if read == 0 {
                        break;
                    }
                    req.extend_from_slice(&chunk[..read]);
                }
                let body = vec![b'a'; exact_body_len + extra];
                let _ = stream.write_all(head);
                let _ = stream.write_all(&body);
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
                while matches!(stream.read(&mut chunk), Ok(n) if n > 0) {}
            }
            Ok(())
        });

        let ok = admin_get(&url, "/status")?;
        assert_eq!(ok.status, 200);
        assert_eq!(ok.body.len(), exact_body_len);

        let too_large = admin_get(&url, "/status");
        assert!(matches!(too_large, Err(ClientError::TooLarge)));

        match server.join() {
            Ok(result) => result?,
            Err(_) => return Err("server thread panicked".into()),
        }
        Ok(())
    }

    #[test]
    fn client_error_display_and_source_match_variants() {
        assert_eq!(
            ClientError::InvalidUrl.to_string(),
            "the admin URL must be http://host[:port]"
        );
        assert!(ClientError::InvalidUrl.source().is_none());

        assert_eq!(
            ClientError::Malformed.to_string(),
            "malformed admin response"
        );
        assert!(ClientError::Malformed.source().is_none());

        assert_eq!(
            ClientError::TooLarge.to_string(),
            "admin response is too large"
        );
        assert!(ClientError::TooLarge.source().is_none());

        let io_err = ClientError::from(io::Error::new(io::ErrorKind::ConnectionRefused, "refused"));
        assert_eq!(io_err.to_string(), "admin request failed: refused");
        assert!(io_err.source().is_some());
    }
}
