//! Which host names a data listener answers.
//!
//! SDKs and containers reach data listeners by more names than an admin
//! listener, but another website still needs a public name it controls. This
//! rule refuses those. It doesn't check `Origin`, because browser apps may use
//! a data API through the service's own CORS rules, and it isn't authentication.

use std::fmt;

use hyper::Uri;
use hyper::header::HeaderMap;

use crate::AllowedHost;
use crate::admin_access::{is_private, normal_host, target};

/// Decides whether a data request is addressed to a name that only this
/// machine, its networks or the operator can point here.
///
/// IP addresses, single-label names such as Compose services, and names under
/// `.localhost`, `.internal`, `.local`, `.invalid` or `.test` are always
/// accepted, on any port. Products add the names they are configured with, and Azure
/// suffixes such as `*.blob.core.windows.net` that a hosts file may map here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DataHosts {
    exact: Vec<AllowedHost>,
    parents: Vec<AllowedHost>,
}

impl DataHosts {
    /// Local and private names only.
    pub fn new() -> Self {
        Self::default()
    }

    /// Also answers to these exact names.
    #[must_use]
    pub fn allow_hosts(mut self, hosts: impl IntoIterator<Item = AllowedHost>) -> Self {
        self.exact.extend(hosts);
        self
    }

    /// Also answers to names written as in a certificate, where `*.example.com`
    /// covers one label. Anything that isn't a host name adds nothing.
    #[must_use]
    pub fn allow_certificate_names<'a>(mut self, names: impl IntoIterator<Item = &'a str>) -> Self {
        for name in names {
            let (list, name) = match name.strip_prefix("*.") {
                Some(parent) => (&mut self.parents, parent),
                None => (&mut self.exact, name),
            };
            list.extend(name.parse::<AllowedHost>());
        }
        self
    }

    /// Checks a request before it is routed. The product answers a refusal
    /// with 403 in its own error format.
    ///
    /// # Errors
    ///
    /// Returns [`UnknownHost`] when the host is missing, repeated, malformed
    /// or not an accepted name.
    pub fn check(&self, uri: &Uri, headers: &HeaderMap) -> Result<(), UnknownHost> {
        match target(uri, headers) {
            Some((name, _)) if self.knows(name) => Ok(()),
            _ => Err(UnknownHost),
        }
    }

    /// Whether `host` was added to this rule, by the operator or by the product.
    /// Unlike [`Self::check`], private names don't count unless they were added.
    /// IPv6 addresses may have brackets.
    ///
    /// Don't use a listener's own rule to decide which other web pages to
    /// trust. It can hold Azure suffixes such as `*.blob.core.windows.net`,
    /// where anyone can publish a page, and certificate names, which often
    /// include `localhost`. Compare exact [`crate::WebOrigin`] values instead. If
    /// you must match by name, build a separate `DataHosts` that holds only the
    /// names the user trusts as web pages.
    pub fn is_added(&self, host: &str) -> bool {
        normal_host(host).is_some_and(|name| {
            self.exact.iter().any(|h| h.0.eq_ignore_ascii_case(&name))
                || name.split_once('.').is_some_and(|(_, parent)| {
                    self.parents
                        .iter()
                        .any(|h| h.0.eq_ignore_ascii_case(parent))
                })
        })
    }

    fn knows(&self, name: &str) -> bool {
        is_private(name) || self.is_added(name)
    }
}

/// The request names a host this listener doesn't answer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownHost;

impl fmt::Display for UnknownHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("this server does not answer to that host name")
    }
}

impl std::error::Error for UnknownHost {}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::{HOST, HeaderValue};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn answers(
        hosts: &DataHosts,
        uri: &str,
        headers: &[&str],
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let mut map = HeaderMap::new();
        for host in headers {
            map.append(HOST, HeaderValue::from_str(host)?);
        }
        Ok(hosts.check(&uri.parse()?, &map).is_ok())
    }

    #[test]
    fn local_and_private_names_are_answered_on_any_port() -> TestResult {
        for host in [
            "localhost",
            "LOCALHOST:10050",
            "127.0.0.1:34805",
            "[::1]:10050",
            "[fd00::20]:10050",
            "0.0.0.0:10050",
            "192.168.1.20:10050",
            "azguard:10050",
            "my_guard-1",
            "account.blob.localhost:10000",
            "host.docker.internal:10050",
            "identity.fstop.internal:10050",
            "azguard.default.svc.cluster.LOCAL",
            "login.test",
        ] {
            assert!(answers(&DataHosts::new(), "/", &[host])?, "{host}");
        }
        Ok(())
    }

    #[test]
    fn other_missing_repeated_and_malformed_hosts_are_refused() -> TestResult {
        for headers in [
            &["login.example:10050"][..],
            &["127.0.0.1.example"],
            &["localhost.example"],
            &["internal.example"],
            &["account.blob.core.windows.net"],
            &["127.1"],
            &[],
            &[""],
            &["localhost", "localhost"],
            &["localhost:"],
            &["localhost:+80"],
            &["localhost:99999"],
            &["localhost."],
            &["user@localhost"],
            &["[::1"],
            &["[::1]x"],
            &["[localhost]"],
            &["::1"],
            &["*"],
        ] {
            assert!(!answers(&DataHosts::new(), "/", headers)?, "{headers:?}");
        }
        Ok(())
    }

    #[test]
    fn added_names_are_exact_and_wildcards_cover_one_label() -> TestResult {
        let hosts = DataHosts::new()
            .allow_hosts(["login.example".parse()?])
            .allow_certificate_names(["*.blob.core.windows.net", "sts.example", "*", "a:1"]);
        for host in [
            "Login.Example:1",
            "sts.example",
            "account.BLOB.core.windows.net",
        ] {
            assert!(answers(&hosts, "/", &[host])?, "{host}");
        }
        for host in [
            "other.example",
            "a.login.example",
            "blob.core.windows.net",
            "a.b.blob.core.windows.net",
            "account.blob.core.windows.net.example",
        ] {
            assert!(!answers(&hosts, "/", &[host])?, "{host}");
        }
        Ok(())
    }

    #[test]
    fn added_names_exclude_private_ones_nobody_added() -> TestResult {
        let hosts = DataHosts::new()
            .allow_hosts(["localhost".parse()?, "::1".parse()?, "10.0.0.7".parse()?])
            .allow_certificate_names(["*.example.com"]);
        for host in [
            "LOCALHOST",
            "::1",
            "[::1]",
            "[0:0:0:0:0:0:0:1]",
            "10.0.0.7",
            "web.example.com",
        ] {
            assert!(hosts.is_added(host), "{host}");
        }
        for host in [
            "",
            "azcrate",
            "127.0.0.1",
            "[::2]",
            "[localhost]",
            "web.internal",
            "example.com",
            "a.b.example.com",
            "localhost:8080",
        ] {
            assert!(!hosts.is_added(host), "{host}");
        }
        Ok(())
    }

    #[test]
    fn a_host_in_the_uri_must_agree_with_the_header() -> TestResult {
        let hosts = DataHosts::new();
        let local = "http://localhost:10050/";
        assert!(answers(&hosts, local, &[])?);
        assert!(answers(&hosts, local, &["localhost:10050"])?);
        assert!(!answers(&hosts, local, &["login.example"])?);
        let foreign = "http://login.example/";
        assert!(!answers(&hosts, foreign, &[])?);
        assert!(!answers(&hosts, foreign, &["localhost"])?);
        Ok(())
    }
}
