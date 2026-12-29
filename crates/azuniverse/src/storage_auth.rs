//! Loopback-only Azure Storage `SharedKey` and `SharedKeyLite` request signer
//! for `/ui/api/explore/azuifer/...` (ADR-0013).
//!
//! Keys stay strictly server-side: they never enter browser JavaScript, DOM,
//! `/discovery/services`, or response headers. `x-ms-date` is derived from the
//! host's active clock (`TestClock` when enabled) so signatures remain within
//! Azuifer's +/-15-minute skew window even when time is shifted.

use std::{collections::BTreeMap, time::SystemTime};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::hmac;

/// Standard public local emulator storage account name (Azurite / Azuifer).
pub const DEVSTORE_ACCOUNT: &str = "devstoreaccount1";

/// Standard public local emulator storage account key (Azurite / Azuifer).
pub const DEVSTORE_KEY: &str =
    "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

/// Default Azure Storage REST API version header when the caller omits one.
pub const DEFAULT_STORAGE_VERSION: &str = "2023-11-03";

/// Optional environment variable overriding the signing key for `devstoreaccount1`.
/// `main` reads it once at startup into an [`AccountKey`].
pub const ACCOUNT_KEY_ENV: &str = "AZUIFER_ACCOUNT_KEY";

const SIGNED_HEADERS: [&str; 11] = [
    "content-encoding",
    "content-language",
    "content-length",
    "content-md5",
    "content-type",
    "date",
    "if-modified-since",
    "if-match",
    "if-none-match",
    "if-unmodified-since",
    "range",
];

/// Signs an outbound loopback `azuifer` request when no `Authorization` header
/// or SAS `sig=` query parameter is already present.
pub fn maybe_sign_storage_request(
    endpoint: Option<&str>,
    method: &str,
    upstream_path: &str,
    headers: &mut Vec<(String, String)>,
    body_len: usize,
    now: SystemTime,
    key: &AccountKey,
) {
    if endpoint.is_some_and(|e| e.eq_ignore_ascii_case("admin")) {
        return;
    }
    if headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
    {
        return;
    }

    let (raw_path, raw_query) = split_path_query(upstream_path);
    let query = fold_query(raw_query);
    if query.contains_key("sig") {
        return;
    }

    let Some(account) = first_path_segment(raw_path) else {
        return;
    };
    if account != DEVSTORE_ACCOUNT {
        return;
    }

    let Some(key_bytes) = key.0.as_deref() else {
        return;
    };

    if !headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("x-ms-date"))
    {
        headers.push(("x-ms-date".to_owned(), httpdate::fmt_http_date(now)));
    }
    if !headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("x-ms-version"))
    {
        headers.push((
            "x-ms-version".to_owned(),
            DEFAULT_STORAGE_VERSION.to_owned(),
        ));
    }

    let is_table = endpoint.is_some_and(|e| e.eq_ignore_ascii_case("table"));
    let (scheme, string_to_sign) = if is_table {
        let date = header_value(headers, "x-ms-date")
            .or_else(|| header_value(headers, "date"))
            .unwrap_or("");
        (
            "SharedKeyLite",
            canonical_table_lite(
                date,
                account,
                raw_path,
                query.get("comp").map(String::as_str),
            ),
        )
    } else {
        (
            "SharedKey",
            canonical_shared_key(method, account, raw_path, &query, headers, body_len),
        )
    };

    let sig = sign_hmac_sha256(key_bytes, &string_to_sign);
    headers.push((
        "authorization".to_owned(),
        format!("{scheme} {account}:{sig}"),
    ));
}

/// The key the explorer signs `devstoreaccount1` requests with.
///
/// `main` builds it once at startup from [`ACCOUNT_KEY_ENV`]
/// and the host passes it to each request, so a request never reads the
/// process environment.
#[derive(Clone)]
pub struct AccountKey(Option<Vec<u8>>);

impl AccountKey {
    /// The key a base64 value names, or [`DEVSTORE_KEY`] when the value is
    /// missing, blank or not base64.
    #[must_use]
    pub fn from_value(raw: Option<&str>) -> Self {
        let custom = raw
            .map(str::trim)
            .filter(|trimmed| !trimmed.is_empty())
            .and_then(|trimmed| STANDARD.decode(trimmed).ok());
        Self(custom.or_else(|| STANDARD.decode(DEVSTORE_KEY).ok()))
    }
}

impl Default for AccountKey {
    fn default() -> Self {
        Self::from_value(None)
    }
}

impl std::fmt::Debug for AccountKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountKey(..)")
    }
}

fn split_path_query(upstream_path: &str) -> (&str, Option<&str>) {
    match upstream_path.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (upstream_path, None),
    }
}

fn first_path_segment(raw_path: &str) -> Option<&str> {
    let trimmed = raw_path.strip_prefix('/').unwrap_or(raw_path);
    let seg = trimmed.split('/').next().unwrap_or("");
    (!seg.is_empty()).then_some(seg)
}

fn header_value<'a>(headers: &'a [(String, String)], target: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(target))
        .map(|(_, v)| v.as_str())
}

fn fold_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_space = false;
    for ch in value.trim().chars() {
        if matches!(ch, ' ' | '\t' | '\r' | '\n') {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn fold_query(raw_query: Option<&str>) -> BTreeMap<String, String> {
    let Some(query) = raw_query else {
        return BTreeMap::new();
    };
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(k).to_ascii_lowercase();
        let val = percent_decode(v);
        grouped.entry(key).or_default().push(val);
    }
    grouped
        .into_iter()
        .map(|(k, mut vals)| {
            vals.sort();
            (k, vals.join(","))
        })
        .collect()
}

fn canonical_x_ms_headers(headers: &[(String, String)]) -> String {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("x-ms-") {
            map.insert(lower, fold_whitespace(value));
        }
    }
    let mut out = String::new();
    for (k, v) in map {
        out.push_str(&k);
        out.push(':');
        out.push_str(&v);
        out.push('\n');
    }
    out
}

pub(crate) fn canonical_shared_key(
    method: &str,
    account: &str,
    raw_path: &str,
    query: &BTreeMap<String, String>,
    headers: &[(String, String)],
    body_len: usize,
) -> String {
    let has_x_ms_date = header_value(headers, "x-ms-date").is_some();
    let mut text = method.to_owned();
    for name in SIGNED_HEADERS {
        text.push('\n');
        match name {
            "content-length" => {
                if body_len > 0 {
                    text.push_str(&body_len.to_string());
                } else if let Some(val) = header_value(headers, "content-length")
                    && val != "0"
                {
                    text.push_str(val);
                }
            }
            "date" if has_x_ms_date => {}
            _ => {
                if let Some(val) = header_value(headers, name) {
                    text.push_str(val);
                }
            }
        }
    }
    text.push('\n');
    text.push_str(&canonical_x_ms_headers(headers));
    text.push('/');
    text.push_str(account);
    text.push_str(raw_path);
    for (k, v) in query {
        text.push('\n');
        text.push_str(k);
        text.push(':');
        text.push_str(v);
    }
    text
}

pub(crate) fn canonical_table_lite(
    date: &str,
    account: &str,
    raw_path: &str,
    comp: Option<&str>,
) -> String {
    let mut text = format!("{date}\n/{account}{raw_path}");
    if let Some(comp) = comp {
        text.push_str("?comp=");
        text.push_str(comp);
    }
    text
}

fn sign_hmac_sha256(key: &[u8], message: &str) -> String {
    let signing_key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&signing_key, message.as_bytes());
    STANDARD.encode(tag.as_ref())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    #[test]
    fn canonical_shared_key_omits_zero_content_length_and_sorts_query() {
        let headers = vec![
            (
                "x-ms-date".to_owned(),
                "Fri, 18 Dec 2026 10:00:00 GMT".to_owned(),
            ),
            ("x-ms-version".to_owned(), "2023-11-03".to_owned()),
        ];
        let query = fold_query(Some("restype=container&comp=list&prefix=logs%2F"));
        let canonical = canonical_shared_key(
            "GET",
            DEVSTORE_ACCOUNT,
            "/devstoreaccount1/mycontainer",
            &query,
            &headers,
            0,
        );
        let expected = concat!(
            "GET\n\n\n\n\n\n\n\n\n\n\n\n",
            "x-ms-date:Fri, 18 Dec 2026 10:00:00 GMT\n",
            "x-ms-version:2023-11-03\n",
            "/devstoreaccount1/devstoreaccount1/mycontainer\n",
            "comp:list\n",
            "prefix:logs/\n",
            "restype:container",
        );
        assert_eq!(canonical, expected);
    }

    #[test]
    fn canonical_shared_key_includes_nonzero_body_length_and_content_type() {
        let headers = vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            ("x-ms-blob-type".to_owned(), "BlockBlob".to_owned()),
            (
                "x-ms-date".to_owned(),
                "Fri, 18 Dec 2026 10:00:00 GMT".to_owned(),
            ),
            ("x-ms-version".to_owned(), "2023-11-03".to_owned()),
        ];
        let canonical = canonical_shared_key(
            "PUT",
            DEVSTORE_ACCOUNT,
            "/devstoreaccount1/c/a.json",
            &BTreeMap::new(),
            &headers,
            17,
        );
        let expected = concat!(
            "PUT\n\n\n17\n\napplication/json\n\n\n\n\n\n\n",
            "x-ms-blob-type:BlockBlob\n",
            "x-ms-date:Fri, 18 Dec 2026 10:00:00 GMT\n",
            "x-ms-version:2023-11-03\n",
            "/devstoreaccount1/devstoreaccount1/c/a.json",
        );
        assert_eq!(canonical, expected);
    }

    #[test]
    fn table_uses_shared_key_lite_and_preserves_existing_auth_or_sas() {
        let fixed = UNIX_EPOCH + Duration::from_secs(1_797_588_000);
        let mut headers = vec![(
            "accept".to_owned(),
            "application/json;odata=nometadata".to_owned(),
        )];
        maybe_sign_storage_request(
            Some("table"),
            "GET",
            "/devstoreaccount1/Tables",
            &mut headers,
            0,
            fixed,
            &AccountKey::from_value(None),
        );
        let auth = header_value(&headers, "authorization").unwrap_or("");
        assert!(
            auth.starts_with("SharedKeyLite devstoreaccount1:"),
            "{auth}"
        );

        // Preserves caller-supplied Authorization header.
        let mut pre_auth = vec![("authorization".to_owned(), "Bearer custom".to_owned())];
        maybe_sign_storage_request(
            Some("blob"),
            "GET",
            "/devstoreaccount1?comp=list",
            &mut pre_auth,
            0,
            fixed,
            &AccountKey::from_value(None),
        );
        assert_eq!(
            header_value(&pre_auth, "authorization"),
            Some("Bearer custom")
        );

        // Skips signing when SAS sig= is present.
        let mut sas_headers = Vec::new();
        maybe_sign_storage_request(
            Some("blob"),
            "GET",
            "/devstoreaccount1/c/b?sv=2023-11-03&sig=abc",
            &mut sas_headers,
            0,
            fixed,
            &AccountKey::from_value(None),
        );
        assert!(header_value(&sas_headers, "authorization").is_none());

        // Skips signing on admin endpoint.
        let mut admin_headers = Vec::new();
        maybe_sign_storage_request(
            Some("admin"),
            "GET",
            "/readyz",
            &mut admin_headers,
            0,
            fixed,
            &AccountKey::from_value(None),
        );
        assert!(header_value(&admin_headers, "authorization").is_none());
    }

    fn table_authorization(key: &AccountKey) -> Option<String> {
        let mut headers = Vec::new();
        maybe_sign_storage_request(
            Some("table"),
            "GET",
            "/devstoreaccount1/Tables",
            &mut headers,
            0,
            UNIX_EPOCH + Duration::from_secs(1_797_588_000),
            key,
        );
        header_value(&headers, "authorization").map(str::to_owned)
    }

    #[test]
    fn a_configured_account_key_signs_the_request() {
        let custom = STANDARD.encode(b"a-custom-account-key");
        let auth = table_authorization(&AccountKey::from_value(Some(&format!(" {custom} "))));
        let canonical = "Fri, 18 Dec 2026 10:00:00 GMT\n/devstoreaccount1/devstoreaccount1/Tables";
        let tag = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, b"a-custom-account-key"),
            canonical.as_bytes(),
        );
        assert_eq!(
            auth.as_deref(),
            Some(format!("SharedKeyLite devstoreaccount1:{}", STANDARD.encode(tag)).as_str())
        );
        assert_ne!(auth, table_authorization(&AccountKey::from_value(None)));
    }

    #[test]
    fn a_missing_blank_or_invalid_account_key_signs_with_the_emulator_key() {
        let emulator = table_authorization(&AccountKey::from_value(Some(DEVSTORE_KEY)));
        assert!(emulator.is_some());
        for raw in [None, Some(""), Some("   "), Some("not base64!")] {
            assert_eq!(
                table_authorization(&AccountKey::from_value(raw)),
                emulator,
                "{raw:?}"
            );
        }
    }
}
