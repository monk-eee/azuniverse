use std::fmt;

pub use azuniverse_discovery::PUBLIC_CLOUD_HOSTS;
use azuniverse_discovery::match_public_cloud_host;

/// Maps one entry of [`PUBLIC_CLOUD_HOSTS`] to a loopback origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlRewrite {
    cloud_host: &'static str,
    local_origin: String,
    subdomain_in_path: bool,
}

impl UrlRewrite {
    /// Rewrites URLs on `cloud_host` to `local_origin`, such as
    /// `https://localhost:8443`, dropping any subdomain such as an account
    /// name. The path, query and fragment are kept.
    ///
    /// # Errors
    ///
    /// Returns [`UrlRewriteError::UnknownCloudHost`] when `cloud_host` is not
    /// in [`PUBLIC_CLOUD_HOSTS`], and [`UrlRewriteError::NotLoopback`] when
    /// `local_origin` is not `http` or `https` on a loopback host without a
    /// path.
    pub fn new(cloud_host: &str, local_origin: &str) -> Result<Self, UrlRewriteError> {
        let cloud_host = PUBLIC_CLOUD_HOSTS
            .iter()
            .copied()
            .find(|known| known.eq_ignore_ascii_case(cloud_host))
            .ok_or_else(|| UrlRewriteError::UnknownCloudHost(cloud_host.to_owned()))?;
        if !loopback_origin(local_origin) {
            return Err(UrlRewriteError::NotLoopback(local_origin.to_owned()));
        }
        Ok(Self {
            cloud_host,
            local_origin: local_origin.trim_end_matches('/').to_owned(),
            subdomain_in_path: false,
        })
    }

    /// Moves the subdomain into the first path segment instead of dropping
    /// it: `https://acct.<host>/c` becomes `<origin>/acct/c`.
    #[must_use]
    pub fn with_subdomain_in_path(mut self) -> Self {
        self.subdomain_in_path = true;
        self
    }

    /// The public-cloud host this rewrite maps.
    pub fn cloud_host(&self) -> &'static str {
        self.cloud_host
    }

    /// The loopback origin URLs are rewritten to.
    pub fn local_origin(&self) -> &str {
        &self.local_origin
    }
}

fn loopback_origin(origin: &str) -> bool {
    let lower = origin.trim_end_matches('/').to_ascii_lowercase();
    let Some(authority) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return false;
    };
    if authority.contains(['/', '?', '#', '@']) {
        return false;
    }
    let host = host_of(authority);
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "[::1]"
        || host
            .strip_prefix("127.")
            .is_some_and(|rest| rest.split('.').count() == 3 && rest.split('.').all(octet))
}

fn octet(part: &str) -> bool {
    !part.is_empty() && part.len() <= 3 && part.parse::<u8>().is_ok()
}

/// The host of an authority without user information, without its port and
/// trailing dot.
fn host_of(authority: &str) -> &str {
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if host.starts_with('[') {
        host.split_once(']')
            .map_or(host, |(inside, _)| &host[..=inside.len()])
    } else {
        host.split_once(':').map_or(host, |(name, _)| name)
    };
    host.trim_end_matches('.')
}

/// A URL rewritten from a public-cloud host to a local origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rewrite {
    pub(crate) cloud_host: &'static str,
    pub(crate) local_origin: String,
}

/// Why a string with a real-cloud URL was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UrlRefusal {
    Unmapped,
    Credential,
}

/// Rewrites every real-cloud URL in `text`. Returns `None` when nothing
/// matched, so the caller keeps the original.
pub(crate) fn rewrite_urls(
    text: &str,
    rewrites: &[UrlRewrite],
) -> Result<Option<(String, Vec<Rewrite>)>, UrlRefusal> {
    let lower = text.to_ascii_lowercase();
    let mut output = String::new();
    let mut done = Vec::new();
    let mut copied = 0;
    let mut cursor = 0;
    while let Some((start, scheme_len)) = next_url(&lower, cursor) {
        let authority_start = start + scheme_len;
        let authority_end = lower[authority_start..]
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '/' | '?' | '#' | '"' | '\'' | '<' | '>' | ';' | ',')
            })
            .map_or(lower.len(), |offset| authority_start + offset);
        cursor = authority_end;
        let authority = &lower[authority_start..authority_end];
        let Some((known, subdomain)) = match_public_cloud_host(host_of(authority)) else {
            continue;
        };
        if authority.contains('@') {
            return Err(UrlRefusal::Credential);
        }
        let rewrite = rewrites
            .iter()
            .find(|rewrite| rewrite.cloud_host == known)
            .ok_or(UrlRefusal::Unmapped)?;
        output.push_str(&text[copied..start]);
        output.push_str(&rewrite.local_origin);
        if rewrite.subdomain_in_path && !subdomain.is_empty() {
            output.push('/');
            output.push_str(&text[authority_start..authority_start + subdomain.len()]);
        }
        copied = authority_end;
        done.push(Rewrite {
            cloud_host: known,
            local_origin: rewrite.local_origin.clone(),
        });
    }
    if done.is_empty() {
        return Ok(None);
    }
    output.push_str(&text[copied..]);
    Ok(Some((output, done)))
}

fn next_url(lower: &str, from: usize) -> Option<(usize, usize)> {
    let rest = lower.get(from..)?;
    [("https://", 8), ("http://", 7)]
        .iter()
        .filter_map(|(scheme, len)| rest.find(scheme).map(|offset| (from + offset, *len)))
        .min_by_key(|(start, _)| *start)
}

/// A URL rewrite was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UrlRewriteError {
    /// The host is not in [`PUBLIC_CLOUD_HOSTS`].
    UnknownCloudHost(String),
    /// The origin is not `http` or `https` on a loopback host, or has a path.
    NotLoopback(String),
}

impl fmt::Display for UrlRewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownCloudHost(host) => {
                write!(f, "{host:?} is not a known public-cloud host")
            }
            Self::NotLoopback(origin) => write!(
                f,
                "{origin:?} is not an http or https origin on a loopback host"
            ),
        }
    }
}

impl std::error::Error for UrlRewriteError {}
