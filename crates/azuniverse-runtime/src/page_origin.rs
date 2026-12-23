//! Which web page a data request came from.

use std::fmt;
use std::str::FromStr;

use hyper::Uri;
use hyper::header::{HeaderMap, ORIGIN};

use crate::admin_access::{normal_host, requested, split_host_port};

/// Where the page that sent a request lives, from its `Origin` header.
///
/// Products decide what to accept. A listener without browser users typically
/// accepts [`Self::Absent`] and [`Self::Same`], and an [`Self::Other`] that
/// equals a [`WebOrigin`] the user listed as trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageOrigin {
    /// No `Origin`: a command line, an SDK or a simple page load.
    Absent,
    /// The page is at the name and port this request was sent to. The scheme
    /// can differ from the listener's when a proxy terminates TLS; compare
    /// [`WebOrigin::scheme`] if that matters.
    Same(WebOrigin),
    /// The page is somewhere else.
    Other(WebOrigin),
    /// `null`, repeated or malformed.
    Invalid,
}

impl PageOrigin {
    /// Reads the origin of a request. Check the host first, for example with
    /// [`crate::DataHosts`]: this only compares the two.
    pub fn of(uri: &Uri, headers: &HeaderMap) -> Self {
        let mut values = headers.get_all(ORIGIN).iter();
        let Some(value) = values.next() else {
            return Self::Absent;
        };
        let origin = value
            .to_str()
            .ok()
            .and_then(|text| text.parse::<WebOrigin>().ok());
        let (Some(origin), None) = (origin, values.next()) else {
            return Self::Invalid;
        };
        if origin.is_at(requested(uri, headers)) {
            Self::Same(origin)
        } else {
            Self::Other(origin)
        }
    }
}

/// A web origin such as `http://localhost:3000`, compared without regard to
/// case or to whether a default port is written out.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WebOrigin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl WebOrigin {
    /// The scheme in lowercase.
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The host in lowercase. IPv6 addresses have brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, with the default filled in for `http` and `https`.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    fn is_at(&self, address: Option<(&str, Option<u16>)>) -> bool {
        let default = default_port(&self.scheme);
        default.is_some()
            && address.is_some_and(|(name, port)| {
                normal_host(name).is_some_and(|name| name == self.host)
                    && port.or(default) == self.port
            })
    }
}

impl FromStr for WebOrigin {
    type Err = InvalidOrigin;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (scheme, address) = value.split_once("://").ok_or(InvalidOrigin)?;
        let valid_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        let (host, port) = split_host_port(address).ok_or(InvalidOrigin)?;
        let host = normal_host(host).ok_or(InvalidOrigin)?;
        if !valid_scheme {
            return Err(InvalidOrigin);
        }
        let scheme = scheme.to_ascii_lowercase();
        Ok(Self {
            port: port.or(default_port(&scheme)),
            scheme,
            host,
        })
    }
}

/// The value is not a web origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidOrigin;

impl fmt::Display for InvalidOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("use an exact origin such as http://localhost:3000, without a path")
    }
}

impl std::error::Error for InvalidOrigin {}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::{HOST, HeaderValue};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn page(
        uri: &str,
        host: Option<&str>,
        origins: &[&str],
    ) -> Result<PageOrigin, Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        if let Some(host) = host {
            headers.insert(HOST, HeaderValue::from_str(host)?);
        }
        for origin in origins {
            headers.append(ORIGIN, HeaderValue::from_str(origin)?);
        }
        Ok(PageOrigin::of(&uri.parse()?, &headers))
    }

    #[test]
    fn a_page_at_the_requested_address_is_the_same() -> TestResult {
        for (host, origin) in [
            ("127.0.0.1:10041", "http://127.0.0.1:10041"),
            ("LOCALHOST:10041", "HTTPS://localhost:10041"),
            ("localhost", "http://localhost"),
            ("localhost:80", "http://localhost"),
            ("localhost", "https://localhost:443"),
            ("localhost:443", "https://localhost"),
            ("[::1]:10041", "http://[0:0:0:0:0:0:0:1]:10041"),
            ("my_bus:10041", "http://my_bus:10041"),
        ] {
            let same = PageOrigin::Same(origin.parse()?);
            assert_eq!(page("/", Some(host), &[origin])?, same, "{host} {origin}");
        }
        let uri = "http://localhost:10041/";
        let same = PageOrigin::Same("http://localhost:10041".parse()?);
        assert_eq!(page(uri, None, &["http://localhost:10041"])?, same);
        assert_eq!(page("/", Some("localhost"), &[])?, PageOrigin::Absent);
        Ok(())
    }

    #[test]
    fn a_page_anywhere_else_is_other() -> TestResult {
        for (host, origin) in [
            (Some("localhost:10041"), "https://other.example"),
            (Some("localhost:10041"), "http://localhost:3000"),
            (Some("localhost:10041"), "http://localhost"),
            (Some("localhost:10041"), "http://127.0.0.1:10041"),
            (Some("localhost:10041"), "ext://localhost:10041"),
            (Some("localhost:80"), "https://localhost"),
            (Some("user@localhost:10041"), "http://localhost:10041"),
            (Some("localhost:bad"), "http://localhost"),
            (None, "http://localhost:10041"),
        ] {
            let other = PageOrigin::Other(origin.parse()?);
            assert_eq!(page("/", host, &[origin])?, other, "{host:?} {origin}");
        }
        let disagreeing = page(
            "http://other.example/",
            Some("localhost"),
            &["http://localhost"],
        )?;
        assert_eq!(disagreeing, PageOrigin::Other("http://localhost".parse()?));
        Ok(())
    }

    #[test]
    fn null_repeated_and_malformed_origins_are_invalid() -> TestResult {
        let own = "http://localhost:10041";
        for origins in [
            &["null"][..],
            &[""],
            &["localhost:10041"],
            &["http://"],
            &["http://localhost:10041/"],
            &["http://localhost:10041/path"],
            &["http://localhost:0"],
            &["http://localhost:+1"],
            &["http://user@localhost:10041"],
            &["http://*.example.com"],
            &["http://[::1"],
            &["http://::1"],
            &["1http://localhost"],
            &["http://localhost, http://localhost"],
            &[own, own],
            &[own, "https://other.example"],
        ] {
            let result = page("/", Some("localhost:10041"), origins)?;
            assert_eq!(result, PageOrigin::Invalid, "{origins:?}");
        }
        Ok(())
    }

    #[test]
    fn origins_expose_normal_parts() -> TestResult {
        let web: WebOrigin = "HTTPS://Web.Example".parse()?;
        assert_eq!(
            (web.scheme(), web.host(), web.port()),
            ("https", "web.example", Some(443))
        );
        assert_eq!(web, "https://web.example:443".parse()?);
        let extension: WebOrigin = "ext://abcdef".parse()?;
        assert_eq!((extension.host(), extension.port()), ("abcdef", None));
        Ok(())
    }
}
