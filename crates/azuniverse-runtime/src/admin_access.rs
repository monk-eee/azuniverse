//! Which requests an admin listener answers.
//!
//! A web page can send requests to a listener on the user's own machine, and
//! can point a name it controls at that machine. The browser states both facts
//! in `Origin` and `Host`, so checking them keeps other websites out. This is
//! not authentication: any local program can still call the admin API.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use clap::Args;
use hyper::Uri;
use hyper::header::{HOST, HeaderMap, ORIGIN};

const HTTP_PORT: u16 = 80;

/// An exact extra name an admin listener answers to, without a scheme,
/// wildcard, port or path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminHost(String);

impl FromStr for AdminHost {
    type Err = InvalidAdminHost;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let label = |part: &str| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        };
        if value.len() > 253 || !value.split('.').all(label) {
            return Err(InvalidAdminHost);
        }
        Ok(Self(value.to_owned()))
    }
}

/// The value is not a plain host name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidAdminHost;

impl fmt::Display for InvalidAdminHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("use an exact host name without a scheme, wildcard, port or path")
    }
}

impl std::error::Error for InvalidAdminHost {}

/// The shared `--allow-admin-host` flag. Flatten it into a product's `serve`
/// options.
#[derive(Args, Clone, Debug, Default, PartialEq, Eq)]
pub struct AdminAccessArgs {
    /// Trust an extra admin Host name (no port). Repeat for each trusted name.
    #[arg(long, value_name = "NAME")]
    pub allow_admin_host: Vec<AdminHost>,
}

impl AdminAccessArgs {
    /// The policy for these names plus the comma-separated names in `env`,
    /// the value of the product's own environment variable.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidAdminHost`] when `env` holds something other than names.
    pub fn resolve(self, env: Option<&str>) -> Result<AdminAccess, InvalidAdminHost> {
        let from_env = env
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::parse::<AdminHost>)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(AdminAccess::new()
            .allow_hosts(self.allow_admin_host)
            .allow_hosts(from_env))
    }
}

/// Decides whether an admin request is addressed to this machine and was not
/// sent by another website.
///
/// `Host` must be `localhost`, a loopback address or an allowed extra name.
/// Its port may differ from the bound one, because containers publish
/// listeners on other ports, unless [`Self::require_port`] is set. `Origin`,
/// when present, must be `http://` followed by the same name and port.
/// `/healthz` and `/readyz` skip the check when there is no `Origin`: container
/// probes send their own `Host`.
///
/// Policies can be layered; a request must then satisfy every one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdminAccess {
    hosts: Vec<AdminHost>,
    port: Option<u16>,
}

impl AdminAccess {
    /// Loopback names and addresses only, on any port.
    pub fn new() -> Self {
        Self::default()
    }

    /// Also answers to these exact names.
    #[must_use]
    pub fn allow_hosts(mut self, hosts: impl IntoIterator<Item = AdminHost>) -> Self {
        self.hosts.extend(hosts);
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
    /// call this and answer 403 with the refusal as text.
    ///
    /// # Errors
    ///
    /// Returns why the request is refused.
    pub fn check(&self, uri: &Uri, headers: &HeaderMap) -> Result<(), AdminRefusal> {
        let mut origins = headers.get_all(ORIGIN).iter();
        let origin = origins.next();
        if origin.is_none() && matches!(uri.path(), "/healthz" | "/readyz") {
            return Ok(());
        }
        let (name, port) = target(uri, headers).ok_or(AdminRefusal::Host)?;
        if !(is_loopback(name) || self.hosts.iter().any(|h| h.0.eq_ignore_ascii_case(name)))
            || self.port.is_some_and(|required| required != port)
        {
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
    /// and streams, before it is routed or its body is read.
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
) -> Result<axum::response::Response, (axum::http::StatusCode, String)> {
    access
        .check(request.uri(), request.headers())
        .map_err(|refusal| (axum::http::StatusCode::FORBIDDEN, refusal.to_string()))?;
    Ok(next.run(request).await)
}

/// Why an admin request was refused. Its text is the response body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AdminRefusal {
    /// `Host` is missing, repeated, malformed or not an accepted name and port.
    Host,
    /// `Origin` is not the address in `Host`.
    Origin,
}

impl fmt::Display for AdminRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Host => {
                "This admin API only answers to 127.0.0.1, localhost or [::1] with its own port. \
                 To use another name you trust, start the server with --allow-admin-host NAME.\n"
            }
            Self::Origin => {
                "This admin API refuses requests from other websites. \
                 Open it directly, for example at http://127.0.0.1 with its own port.\n"
            }
        })
    }
}

impl std::error::Error for AdminRefusal {}

/// The single name and port the client addressed. HTTP/2 and absolute-form
/// requests carry it in the URI; a `Host` header must then agree.
fn target<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> Option<(&'a str, u16)> {
    let mut hosts = headers.get_all(HOST).iter();
    let header = match hosts.next() {
        Some(value) => Some(split_authority(value.to_str().ok()?)?),
        None => None,
    };
    if hosts.next().is_some() {
        return None;
    }
    let Some(authority) = uri.authority() else {
        return header;
    };
    let addressed = split_authority(authority.as_str())?;
    header
        .is_none_or(|(name, port)| name.eq_ignore_ascii_case(addressed.0) && port == addressed.1)
        .then_some(addressed)
}

/// Splits `name[:port]`. The name keeps any user info, so it matches nothing.
fn split_authority(value: &str) -> Option<(&str, u16)> {
    let end = if value.starts_with('[') {
        value.find(']')? + 1
    } else {
        value.find(':').unwrap_or(value.len())
    };
    let (name, rest) = value.split_at_checked(end)?;
    if rest.is_empty() {
        return Some((name, HTTP_PORT));
    }
    let digits = rest.strip_prefix(':')?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = digits.parse().ok().filter(|port| *port != 0)?;
    Some((name, port))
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

#[cfg(test)]
#[path = "admin_access_tests.rs"]
mod tests;
