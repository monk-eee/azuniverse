//! A bounded, std-only HTTP/1.1 client for loopback admin calls.

use std::{
    error::Error,
    fmt,
    io::{self, Read as _, Write as _},
    net::{TcpStream, ToSocketAddrs as _},
    time::Duration,
};

/// Largest response body accepted.
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_HEAD_BYTES: usize = 16 * 1024;

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

#[derive(Debug)]
pub enum ClientError {
    /// Only `http://host:port` base URLs are supported.
    InvalidUrl,
    Io(io::Error),
    Malformed,
    TooLarge,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("expected an http://host:port URL"),
            Self::Io(error) => write!(f, "{error}"),
            Self::Malformed => f.write_str("malformed HTTP response"),
            Self::TooLarge => f.write_str("HTTP response is too large"),
        }
    }
}

impl Error for ClientError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// The `host:port` authority of an `http://` base URL with no path.
pub fn authority(base: &str) -> Option<&str> {
    let rest = base.strip_prefix("http://")?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    (!authority.is_empty() && !authority.contains(['/', '@', '?', '#', ' '])).then_some(authority)
}

/// Sends one request with `Connection: close` and reads the whole bounded reply.
pub fn send(
    base: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
) -> Result<Reply, ClientError> {
    let authority = authority(base).ok_or(ClientError::InvalidUrl)?;
    if !path.starts_with('/') || path.contains([' ', '\r', '\n']) {
        return Err(ClientError::InvalidUrl);
    }
    let addr = authority
        .to_socket_addrs()?
        .next()
        .ok_or(ClientError::InvalidUrl)?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        if [name, value].iter().any(|part| part.contains(['\r', '\n'])) {
            return Err(ClientError::InvalidUrl);
        }
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    stream.write_all(body)?;
    let mut raw = Vec::new();
    let limit = (MAX_HEAD_BYTES + 2 * MAX_RESPONSE_BYTES) as u64;
    stream.take(limit + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > limit {
        return Err(ClientError::TooLarge);
    }
    parse(&raw)
}

fn parse(raw: &[u8]) -> Result<Reply, ClientError> {
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .filter(|&end| end <= MAX_HEAD_BYTES)
        .ok_or(ClientError::Malformed)?;
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| ClientError::Malformed)?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or(ClientError::Malformed)?;
    let chunked = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.trim().eq_ignore_ascii_case("chunked")
        })
    });
    let body = &raw[end + 4..];
    let body = if chunked {
        dechunk(body)?
    } else {
        body.to_vec()
    };
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(ClientError::TooLarge);
    }
    Ok(Reply { status, body })
}

fn dechunk(mut input: &[u8]) -> Result<Vec<u8>, ClientError> {
    let mut body = Vec::new();
    loop {
        let line_end = input
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or(ClientError::Malformed)?;
        let size_text =
            std::str::from_utf8(&input[..line_end]).map_err(|_| ClientError::Malformed)?;
        let size_text = size_text.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| ClientError::Malformed)?;
        input = &input[line_end + 2..];
        if size == 0 {
            return Ok(body);
        }
        if body.len() + size > MAX_RESPONSE_BYTES {
            return Err(ClientError::TooLarge);
        }
        let chunk = input.get(..size).ok_or(ClientError::Malformed)?;
        body.extend_from_slice(chunk);
        input = input.get(size + 2..).ok_or(ClientError::Malformed)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorities_come_only_from_plain_http_bases() {
        assert_eq!(authority("http://127.0.0.1:10010"), Some("127.0.0.1:10010"));
        assert_eq!(authority("http://localhost:1/"), Some("localhost:1"));
        for base in [
            "https://127.0.0.1:1",
            "http://",
            "http://a@127.0.0.1:1",
            "http://127.0.0.1:1/path",
            "127.0.0.1:1",
        ] {
            assert_eq!(authority(base), None, "{base}");
        }
    }

    #[test]
    fn replies_parse_with_length_or_chunks() -> Result<(), ClientError> {
        let plain = parse(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok")?;
        assert_eq!((plain.status, plain.text().as_str()), (201, "ok"));
        let chunked = parse(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n",
        )?;
        assert_eq!(chunked.text(), "abcde");
        Ok(())
    }

    #[test]
    fn malformed_replies_are_rejected() {
        for raw in [
            &b"HTTP/1.1 200 OK\r\n"[..],
            b"garbage\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab",
        ] {
            assert!(parse(raw).is_err());
        }
    }
}
