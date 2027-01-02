//! Answering a product's standard `Bearer` challenge with a token from the
//! host's issuer, for products `up` started and set to trust it (ADR-0033).
//! The token goes only into the one retried upstream request.

use axum::http::{HeaderMap, header};
use azuniverse_identity::{LocalIssuer, MintRequest};

/// The largest request body the explorer keeps so it can send it again.
pub(super) const RETRY_BODY_LIMIT: usize = 1024 * 1024;
const MAX_AUDIENCE_LEN: usize = 512;
const WORKBENCH_OBJECT_ID: &str = "00000000-0000-0000-0000-00000000a202";
const WORKBENCH_APP_ID: &str = "azuniverse-workbench";

/// The audience the first `Bearer` challenge in `headers` asks for: its
/// `resource` or `resource_id`, else its first `scope` without a `/.default`
/// suffix. Parameters may be quoted and comma-separated, as Key Vault sends
/// them, or bare and space-separated, as Azure Storage sends them.
pub(super) fn challenged_audience(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::WWW_AUTHENTICATE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(bearer_audience)
}

/// An `authorization` value carrying a host token for `audience`.
pub(super) fn bearer_for(issuer: &LocalIssuer, audience: String) -> Option<String> {
    let minted = issuer
        .mint(&MintRequest {
            audience,
            object_id: WORKBENCH_OBJECT_ID.to_owned(),
            app_id: Some(WORKBENCH_APP_ID.to_owned()),
            ..MintRequest::default()
        })
        .ok()?;
    Some(format!("Bearer {}", minted.access_token))
}

fn bearer_audience(value: &str) -> Option<String> {
    let (scheme, rest) = value.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let params = auth_params(rest)?;
    let find = |key: &str| {
        params
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    };
    let audience = match find("resource").or_else(|| find("resource_id")) {
        Some(resource) => resource,
        None => {
            let scope = find("scope")?.split_whitespace().next()?;
            scope.strip_suffix("/.default").unwrap_or(scope)
        }
    };
    let usable = !audience.is_empty()
        && audience.len() <= MAX_AUDIENCE_LEN
        && !audience
            .chars()
            .any(|c| c.is_control() || c.is_whitespace());
    usable.then(|| audience.to_owned())
}

/// Splits `key="quoted value", key=value` or `key=value key=value` pairs;
/// `None` when malformed.
fn auth_params(input: &str) -> Option<Vec<(String, String)>> {
    let mut params = Vec::new();
    let mut chars = input.chars().peekable();
    loop {
        while chars.next_if(|&c| c == ',' || c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            return Some(params);
        }
        let key: String =
            std::iter::from_fn(|| chars.next_if(|&c| c != '=' && c != ',' && !c.is_whitespace()))
                .collect();
        chars.next_if_eq(&'=')?;
        let mut value = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => value.push(chars.next()?),
                    c => value.push(c),
                }
            }
        } else {
            value.extend(std::iter::from_fn(|| {
                chars.next_if(|&c| c != ',' && !c.is_whitespace())
            }));
        }
        params.push((key, value));
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn challenge(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_str(value).unwrap_or(HeaderValue::from_static("")),
            );
        }
        headers
    }

    #[test]
    fn a_bearer_challenge_names_its_resource_or_scope() {
        let key_vault = r#"Bearer authorization="https://login.microsoftonline.com/00000000-0000-0000-0000-000000000000", resource="https://vault.azure.net""#;
        assert_eq!(
            challenged_audience(&challenge(&[key_vault])).as_deref(),
            Some("https://vault.azure.net")
        );
        assert_eq!(
            challenged_audience(&challenge(&[
                "Basic realm=\"x\"",
                "bearer scope=\"api://app/.default other\", error=invalid_token"
            ]))
            .as_deref(),
            Some("api://app")
        );
        assert_eq!(
            challenged_audience(&challenge(&[
                "Bearer authorization_uri=https://login.example/t/oauth2/authorize resource_id=https://storage.azure.com"
            ]))
            .as_deref(),
            Some("https://storage.azure.com")
        );
    }

    #[test]
    fn other_or_malformed_challenges_get_no_token() {
        for value in [
            "Basic realm=\"x\"",
            "Bearer realm=\"x\"",
            "Bearer resource=\"unterminated",
            "Bearer resource=\"\"",
            "Bearer resource=\"a b\"",
            "SharedKey resource=\"https://vault.azure.net\"",
        ] {
            assert_eq!(challenged_audience(&challenge(&[value])), None, "{value}");
        }
        assert_eq!(challenged_audience(&HeaderMap::new()), None);
    }
}
