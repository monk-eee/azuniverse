//! A bounded, std-only HTTP/1.1 client for loopback admin calls.

use std::{
    error::Error,
    fmt,
    io::{self, Read as _, Write as _},
    net::{IpAddr, Ipv4Addr, TcpStream, ToSocketAddrs as _},
    path::Path,
    sync::Arc,
    time::Duration,
};

use azuniverse_ui::is_loopback_host;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};

// Only small control-plane replies are collected. Explorer transfers use streaming HTTP.
const ADMIN_REPLY_BYTES: usize = 1024 * 1024;
// Bound parser memory even when the peer never terminates its headers.
pub const MAX_HEAD_BYTES: usize = 16 * 1024;

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    /// The `WWW-Authenticate` value of a 401.
    pub challenge: Option<String>,
}

#[cfg(test)]
impl Reply {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

#[derive(Debug)]
pub enum ClientError {
    /// Only `http://host:port` (or `https://host:port` for loopback explore) base URLs are supported.
    InvalidUrl,
    /// Target host is not a loopback address (`127.0.0.1`, `[::1]`, or `localhost`).
    NonLoopback,
    HostListener,
    Io(io::Error),
    Malformed,
    TooLarge,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("expected an http(s)://host:port URL"),
            Self::NonLoopback => f.write_str("refusing non-loopback target URL"),
            Self::HostListener => f.write_str("refusing to explore a host listener"),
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

/// Parses an `http://` or `https://` base URL into `(is_tls, authority_with_optional_port)`.
pub fn parse_base(base: &str) -> Option<(bool, &str)> {
    let (is_tls, rest) = if let Some(rest) = base.strip_prefix("http://") {
        (false, rest)
    } else {
        let rest = base.strip_prefix("https://")?;
        (true, rest)
    };
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    (!authority.is_empty() && !authority.contains(['/', '@', '?', '#', ' ']))
        .then_some((is_tls, authority))
}

/// Sends one HTTP/1.1 request to a strictly loopback `http://` or `https://` target (trusting
/// `ca_pem_path` for `https://`). Never follows redirects; caps response bodies at 1 MiB.
pub fn send_loopback(
    base: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
    ca_pem_path: Option<&Path>,
) -> Result<Reply, ClientError> {
    let (is_tls, authority) = parse_base(base).ok_or(ClientError::InvalidUrl)?;
    if !is_loopback_host(authority) {
        return Err(ClientError::NonLoopback);
    }
    if !path.starts_with('/') || path.contains([' ', '\r', '\n']) {
        return Err(ClientError::InvalidUrl);
    }
    let connect_target = if has_port(authority) {
        authority.to_owned()
    } else {
        format!("{authority}:{}", if is_tls { 443 } else { 80 })
    };
    let addr = connect_target
        .to_socket_addrs()?
        .find(|a| a.ip().is_loopback())
        .ok_or(ClientError::NonLoopback)?;
    let mut tcp = TcpStream::connect_timeout(&addr, timeout)?;
    tcp.set_read_timeout(Some(timeout))?;
    tcp.set_write_timeout(Some(timeout))?;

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

    let limit = (MAX_HEAD_BYTES + 2 * ADMIN_REPLY_BYTES) as u64;
    let mut raw = Vec::new();
    if is_tls {
        let tls_cfg = build_tls_client_config(ca_pem_path)?;
        let host_only = strip_port_for_sni(authority);
        let server_name =
            ServerName::try_from(host_only.to_owned()).map_err(|_| ClientError::InvalidUrl)?;
        let conn = rustls::ClientConnection::new(Arc::new(tls_cfg), server_name)
            .map_err(|err| ClientError::Io(io::Error::other(err)))?;
        let mut tls = rustls::StreamOwned::new(conn, tcp);
        tls.write_all(request.as_bytes())?;
        tls.write_all(body)?;
        tls.flush()?;
        tls.take(limit + 1).read_to_end(&mut raw)?;
    } else {
        tcp.write_all(request.as_bytes())?;
        tcp.write_all(body)?;
        tcp.take(limit + 1).read_to_end(&mut raw)?;
    }
    if raw.len() as u64 > limit {
        return Err(ClientError::TooLarge);
    }
    parse(&raw)
}

pub fn has_port(authority: &str) -> bool {
    if let Some(rest) = authority.strip_prefix('[') {
        rest.contains("]:")
    } else {
        authority.contains(':')
    }
}

/// Whether an explorer target authority names this machine: a loopback IP
/// literal, or `localhost` or any name under `.localhost`, which RFC 6761
/// section 6.3 reserves for loopback, each with an optional non-zero port.
///
/// Products register named local hosts such as
/// `default.vault.azcipher.localhost` in discovery. This is deliberately not
/// [`is_loopback_host`], the UI's DNS-rebinding `Host` guard.
pub fn is_loopback_target(authority: &str) -> bool {
    match split_target(authority) {
        Some((TargetHost::Ip(ip), _)) => ip.is_loopback(),
        Some((TargetHost::Localhost, _)) => true,
        None => false,
    }
}

/// The port to dial for a `localhost` or `*.localhost` target. Such names are
/// loopback by definition, and many resolvers do not know `*.localhost`.
pub fn localhost_target_port(authority: &str, default_port: u16) -> Option<u16> {
    match split_target(authority)? {
        (TargetHost::Localhost, port) => Some(port.unwrap_or(default_port)),
        (TargetHost::Ip(_), _) => None,
    }
}

enum TargetHost {
    Ip(IpAddr),
    Localhost,
}

fn split_target(authority: &str) -> Option<(TargetHost, Option<u16>)> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (ip, port) = rest.split_once(']')?;
        (TargetHost::Ip(IpAddr::V6(ip.parse().ok()?)), port)
    } else {
        let (name, port) = authority
            .find(':')
            .map_or((authority, ""), |at| authority.split_at(at));
        let host = if is_localhost_name(name) {
            TargetHost::Localhost
        } else {
            TargetHost::Ip(IpAddr::V4(name.parse::<Ipv4Addr>().ok()?))
        };
        (host, port)
    };
    let port = match port {
        "" => None,
        port => Some(parse_port(port.strip_prefix(':')?)?),
    };
    Some((host, port))
}

fn parse_port(digits: &str) -> Option<u16> {
    if !(1..=5).contains(&digits.len()) || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&port| port != 0)
}

fn is_localhost_name(name: &str) -> bool {
    let mut labels = name.rsplit('.');
    name.len() <= 253
        && labels
            .next()
            .is_some_and(|tld| tld.eq_ignore_ascii_case("localhost"))
        && labels.all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

pub fn strip_port_for_sni(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or(authority)
    } else {
        authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host)
    }
}

pub fn build_tls_client_config(
    ca_pem_path: Option<&Path>,
) -> Result<rustls::ClientConfig, ClientError> {
    let mut roots = rustls::RootCertStore::empty();
    if let Some(path) = ca_pem_path
        && path.exists()
    {
        let pem_bytes = std::fs::read(path)?;
        for cert in CertificateDer::pem_slice_iter(&pem_bytes) {
            let der = cert.map_err(|err| ClientError::Io(io::Error::other(err)))?;
            roots
                .add(der)
                .map_err(|err| ClientError::Io(io::Error::other(err)))?;
        }
    }
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| ClientError::Io(io::Error::other(err)))
        .map(|b| b.with_root_certificates(roots).with_no_client_auth())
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
    let limit = (MAX_HEAD_BYTES + 2 * ADMIN_REPLY_BYTES) as u64;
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
    let mut chunked = false;
    let mut challenge = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let n = name.trim();
            let v = value.trim();
            if n.eq_ignore_ascii_case("transfer-encoding") && v.eq_ignore_ascii_case("chunked") {
                chunked = true;
            }
            if n.eq_ignore_ascii_case("www-authenticate") {
                challenge = Some(v.to_owned());
            }
        }
    }
    let body = &raw[end + 4..];
    let body = if chunked {
        dechunk(body)?
    } else {
        body.to_vec()
    };
    if body.len() > ADMIN_REPLY_BYTES {
        return Err(ClientError::TooLarge);
    }
    Ok(Reply {
        status,
        body,
        challenge,
    })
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
        if size > ADMIN_REPLY_BYTES - body.len() {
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
    fn explorer_targets_accept_loopback_ips_and_localhost_names() {
        for target in [
            "localhost",
            "LOCALHOST:7000",
            "a.localhost:10020",
            "default.vault.azcipher.localhost",
            "Default.Vault.Azcipher.LocalHost:10020",
            "127.0.0.1:2",
            "127.1.2.3",
            "[::1]",
            "[::1]:1",
        ] {
            assert!(is_loopback_target(target), "{target}");
        }
        for target in [
            "",
            "localhost.evil.com",
            "evil.com",
            "xlocalhost",
            "a..localhost",
            ".localhost",
            "localhost.",
            "-a.localhost",
            "a_b.localhost",
            "10.0.0.1",
            "10.0.0.1:7000",
            "[::]:1",
            "[127.0.0.1]:1",
            "::1",
            "localhost:",
            "localhost:0",
            "localhost:65536",
            "a.localhost:abc",
            "a.localhost:80:80",
            "[::1]1",
        ] {
            assert!(!is_loopback_target(target), "{target}");
        }
    }

    #[test]
    fn only_localhost_names_skip_resolution() {
        assert_eq!(localhost_target_port("a.localhost:10020", 80), Some(10020));
        assert_eq!(localhost_target_port("localhost", 443), Some(443));
        assert_eq!(localhost_target_port("127.0.0.1:10020", 80), None);
        assert_eq!(localhost_target_port("evil.com:10020", 80), None);
    }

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
