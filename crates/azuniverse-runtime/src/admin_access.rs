//! Which requests an admin listener answers.
//!
//! A web page can send requests to a listener on the user's own machine, and
//! can point a name it controls at that machine. The browser states both facts
//! in `Origin` and `Host`, so checking them keeps other websites out. This is
//! not authentication: any local program can still call the admin API.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;

use clap::Args;
use hyper::Uri;
use hyper::header::{HOST, HeaderMap, ORIGIN};

const HTTP_PORT: u16 = 80;
/// Last labels that public DNS never serves.
const PRIVATE_SUFFIXES: [&str; 5] = ["localhost", "internal", "local", "invalid", "test"];

/// An exact extra name or IP address a listener answers to, without a scheme,
/// wildcard, port or path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedHost(pub(crate) String);

impl FromStr for AllowedHost {
    type Err = InvalidHost;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let label = |part: &str| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        };
        if let Ok(ip) = value.parse::<Ipv6Addr>() {
            // As `Host` and `Origin` write it.
            return Ok(Self(format!("[{ip}]")));
        }
        if value.len() > 253 || !value.split('.').all(label) {
            return Err(InvalidHost);
        }
        Ok(Self(value.to_owned()))
    }
}

impl AllowedHost {
    /// The comma-separated names in an environment variable. Blank entries
    /// are ignored.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidHost`] for the first entry that is not a plain name.
    pub fn parse_list(value: &str) -> Result<Vec<Self>, InvalidHost> {
        value
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::parse)
            .collect()
    }
}

/// The value is not a plain host name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidHost;

impl fmt::Display for InvalidHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("use an exact host name without a scheme, wildcard, port or path")
    }
}

impl std::error::Error for InvalidHost {}

/// The shared `--allow-admin-host` flag. Flatten it into a product's `serve`
/// options.
#[derive(Args, Clone, Debug, Default, PartialEq, Eq)]
pub struct AdminAccessArgs {
    /// Trust an extra admin Host name (no port). Repeat for each trusted name.
    #[arg(long, value_name = "NAME")]
    pub allow_admin_host: Vec<AllowedHost>,
}

impl AdminAccessArgs {
    /// The policy for these names plus the comma-separated names in `env`,
    /// the value of the product's own environment variable.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidHost`] when `env` holds something other than names.
    pub fn resolve(self, env: Option<&str>) -> Result<AdminAccess, InvalidHost> {
        let from_env = AllowedHost::parse_list(env.unwrap_or_default())?;
        Ok(AdminAccess::new()
            .allow_hosts(self.allow_admin_host)
            .allow_hosts(from_env))
    }
}

/// Decides whether an admin request is addressed to this machine and was not
/// sent by another website.
///
/// `Host` must be `localhost`, a loopback address or an allowed extra name. A
/// listener that isn't on loopback is there for other containers or machines,
/// so it also answers private names: see [`Self::for_listener`].
/// Its port may differ from the bound one, because containers publish
/// listeners on other ports, unless [`Self::require_port`] is set. `Origin`,
/// when present, must be `http://` followed by the same name and port.
/// `/healthz` and `/readyz` skip the check when there is no `Origin`: container
/// probes send their own `Host`.
///
/// Policies can be layered; a request must then satisfy every one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdminAccess {
    hosts: Vec<AllowedHost>,
    port: Option<u16>,
    private_names: bool,
}

impl AdminAccess {
    /// Loopback names and addresses only, on any port.
    pub fn new() -> Self {
        Self::default()
    }

    /// Also answers to these exact names.
    #[must_use]
    pub fn allow_hosts(mut self, hosts: impl IntoIterator<Item = AllowedHost>) -> Self {
        self.hosts.extend(hosts);
        self
    }

    /// Fits the policy to the address the listener is bound to. Unless that is
    /// loopback, IP addresses, single-label names such as Compose services, and
    /// names under `.localhost`, `.internal`, `.local`, `.invalid` or `.test`
    /// are accepted too. An internet site can't point those at this machine.
    /// [`crate::serve_admin`] does this itself.
    #[must_use]
    pub fn for_listener(mut self, address: SocketAddr) -> Self {
        // `::ffff:127.0.0.1` is loopback too.
        self.private_names = !address.ip().to_canonical().is_loopback();
        self
    }

    /// Requires `Host` to name this port, for a listener that is never
    /// published on another one.
    #[must_use]
    pub fn require_port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// Checks a request before it is routed. Listeners that don't use `axum`
    /// call this and answer 403 with [`AdminRefusal::to_json`].
    ///
    /// # Errors
    ///
    /// Returns why the request is refused.
    pub fn check(&self, uri: &Uri, headers: &HeaderMap) -> Result<(), AdminRefusal> {
        let mut origins = headers.get_all(ORIGIN).iter();
        let origin = origins.next();
        if origin.is_none() && crate::OPEN_ADMIN_PATHS.contains(&uri.path()) {
            return Ok(());
        }
        let (name, port) = target(uri, headers).ok_or(AdminRefusal::Host)?;
        let known = is_loopback(name)
            || self.private_names && is_private(name)
            || self.hosts.iter().any(|h| h.0.eq_ignore_ascii_case(name));
        if !known || self.port.is_some_and(|required| required != port) {
            return Err(AdminRefusal::Host);
        }
        let Some(origin) = origin else {
            return Ok(());
        };
        let same = origins.next().is_none()
            && origin
                .to_str()
                .ok()
                .and_then(|value| value.strip_prefix("http://"))
                .and_then(split_authority)
                .is_some_and(|(n, p)| n.eq_ignore_ascii_case(name) && p == port);
        if same {
            Ok(())
        } else {
            Err(AdminRefusal::Origin)
        }
    }

    /// Checks every request to `router`, including unknown paths, upgrades
    /// and streams, before it is routed. The body of a refused request is read
    /// and dropped first, see [`discard_body`](crate::discard_body). Routes added
    /// to the result afterwards are not checked.
    #[cfg(feature = "axum")]
    pub fn protect(self, router: axum::Router) -> axum::Router {
        router.layer(axum::middleware::from_fn_with_state(
            std::sync::Arc::new(self),
            guard,
        ))
    }
}

#[cfg(feature = "axum")]
async fn guard(
    axum::extract::State(access): axum::extract::State<std::sync::Arc<AdminAccess>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse as _;

    match access.check(request.uri(), request.headers()) {
        Ok(()) => next.run(request).await,
        Err(refusal) => {
            crate::discard_body(request.into_body()).await;
            (
                StatusCode::FORBIDDEN,
                [(header::CONTENT_TYPE, "application/json")],
                refusal.to_json(),
            )
                .into_response()
        }
    }
}

/// Why an admin request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AdminRefusal {
    /// `Host` is missing, repeated, malformed or not an accepted name and port.
    Host,
    /// `Origin` is not the address in `Host`.
    Origin,
}

impl AdminRefusal {
    /// The response body: `error` is `forbidden`, `error_description` is this
    /// refusal's text.
    pub fn to_json(self) -> String {
        serde_json::json!({ "error": "forbidden", "error_description": self.to_string() })
            .to_string()
    }
}

impl fmt::Display for AdminRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Host => {
                "This admin API only answers to 127.0.0.1, localhost or [::1] with its own port. \
                 To use another name you trust, start the server with --allow-admin-host NAME."
            }
            Self::Origin => {
                "This admin API refuses requests from other websites. \
                 Open it directly, for example at http://127.0.0.1 with its own port."
            }
        })
    }
}

impl std::error::Error for AdminRefusal {}

/// The single name and port the client addressed, with 80 for a missing port.
pub(crate) fn target<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> Option<(&'a str, u16)> {
    let (name, port) = requested(uri, headers)?;
    Some((name, port.unwrap_or(HTTP_PORT)))
}

/// The single name and optional port the client addressed. HTTP/2 and
/// absolute-form requests carry it in the URI; a `Host` header must then agree.
pub(crate) fn requested<'a>(
    uri: &'a Uri,
    headers: &'a HeaderMap,
) -> Option<(&'a str, Option<u16>)> {
    let mut hosts = headers.get_all(HOST).iter();
    let header = match hosts.next() {
        Some(value) => Some(split_host_port(value.to_str().ok()?)?),
        None => None,
    };
    if hosts.next().is_some() {
        return None;
    }
    let Some(authority) = uri.authority() else {
        return header;
    };
    let addressed = split_host_port(authority.as_str())?;
    header
        .is_none_or(|(name, port)| {
            name.eq_ignore_ascii_case(addressed.0)
                && port.unwrap_or(HTTP_PORT) == addressed.1.unwrap_or(HTTP_PORT)
        })
        .then_some(addressed)
}

fn split_authority(value: &str) -> Option<(&str, u16)> {
    split_host_port(value).map(|(name, port)| (name, port.unwrap_or(HTTP_PORT)))
}

/// Splits `name[:port]`. The name keeps any user info, so it matches nothing.
pub(crate) fn split_host_port(value: &str) -> Option<(&str, Option<u16>)> {
    let end = if value.starts_with('[') {
        value.find(']')? + 1
    } else {
        value.find(':').unwrap_or(value.len())
    };
    let (name, rest) = value.split_at_checked(end)?;
    if rest.is_empty() {
        return Some((name, None));
    }
    let digits = rest.strip_prefix(':')?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = digits.parse().ok().filter(|port| *port != 0)?;
    Some((name, Some(port)))
}

/// Lowercase, with IPv6 addresses in brackets and in their shortest form.
pub(crate) fn normal_host(host: &str) -> Option<String> {
    if let Some(rest) = host.strip_prefix('[') {
        let ip = rest.strip_suffix(']')?.parse::<Ipv6Addr>().ok()?;
        return Some(format!("[{ip}]"));
    }
    let host = host.parse::<AllowedHost>().ok()?;
    Some(host.0.to_ascii_lowercase())
}

fn is_loopback(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix('[') {
        return rest
            .strip_suffix(']')
            .and_then(|ip| ip.parse::<Ipv6Addr>().ok())
            .is_some_and(|ip| ip.is_loopback());
    }
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether `name` is an IP address, a single label or under a private suffix.
pub(crate) fn is_private(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix('[') {
        return rest
            .strip_suffix(']')
            .is_some_and(|ip| ip.parse::<Ipv6Addr>().is_ok());
    }
    let last = name.rsplit('.').next().unwrap_or(name);
    name.parse::<Ipv4Addr>().is_ok()
        || name.parse::<AllowedHost>().is_ok()
            && (last == name
                || PRIVATE_SUFFIXES
                    .iter()
                    .any(|s| last.eq_ignore_ascii_case(s)))
}

#[cfg(test)]
#[path = "admin_access_tests.rs"]
mod tests;
