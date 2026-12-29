//! Read-only scans of one imported string: credentials in URL queries and
//! fragments, and GUID-shaped substrings.

use azuniverse_discovery::{find_public_cloud_host, is_credential_parameter};

/// Layers of percent-encoding undone before a parameter counts as hidden.
const MAX_DECODE_LAYERS: usize = 8;

/// The name reported for a parameter still encoded after
/// [`MAX_DECODE_LAYERS`] layers.
pub(crate) const OVER_ENCODED: &str = "(over-encoded parameter)";

/// Characters that separate parameters in a query, fragment or connection
/// string.
const SEPARATORS: [char; 4] = ['?', '#', '&', ';'];

/// The lowercase name of the first credential parameter in `text`, from
/// the platform's [`CREDENTIAL_NAMES`](azuniverse_discovery::CREDENTIAL_NAMES)
/// and [`CREDENTIAL_QUERY_PARAMETERS`](azuniverse_discovery::CREDENTIAL_QUERY_PARAMETERS)
/// or from `declared`, in any URL query or fragment or
/// any `&`- or `;`-separated parameter list, such as a connection string
/// holding a shared access signature. Names, and the separators and `=`
/// around them, are compared after each round of percent-decoding; values
/// are never returned.
pub(crate) fn url_credential(text: &str, declared: &[String]) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
        .filter(|token| token.contains(SEPARATORS) || token.contains('%'))
        .find_map(|token| {
            let mut layer = token.to_owned();
            for _ in 0..=MAX_DECODE_LAYERS {
                if let Some(name) = credential_in_token(&layer, declared) {
                    return Some(name);
                }
                let decoded = percent_decode(&layer);
                if decoded == layer {
                    return None;
                }
                layer = decoded;
            }
            Some(OVER_ENCODED.to_owned())
        })
}

fn credential_in_token(token: &str, declared: &[String]) -> Option<String> {
    if !token.contains(SEPARATORS) {
        return None;
    }
    token.split(SEPARATORS).find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        if value.is_empty() {
            return None;
        }
        let name = name.trim().to_ascii_lowercase();
        (is_credential_parameter(&name) || declared.contains(&name)).then_some(name)
    })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = |offset: usize| {
            bytes
                .get(index + offset)
                .and_then(|byte| char::from(*byte).to_digit(16))
        };
        match (bytes[index], hex(1), hex(2)) {
            (b'%', Some(high), Some(low)) => {
                // Two hex digits are below 256.
                output.push(u8::try_from(high * 16 + low).unwrap_or(b'%'));
                index += 3;
            }
            (byte, _, _) => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

pub(crate) fn cloud_host(text: &str) -> Option<&'static str> {
    let mut layer = std::borrow::Cow::Borrowed(text);
    for _ in 0..=MAX_DECODE_LAYERS {
        if let Some(host) = find_public_cloud_host(&layer) {
            return Some(host);
        }
        let decoded = percent_decode(&layer);
        if decoded == layer {
            break;
        }
        layer = std::borrow::Cow::Owned(decoded);
    }
    None
}

/// Length of a hyphenated GUID.
pub(crate) const GUID_LEN: usize = 36;

/// Byte offsets and lowercase forms of every hyphenated GUID in `text`, in
/// any case and also inside braces, not run into other letters or digits.
pub(crate) fn guids(text: &str) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index + GUID_LEN <= bytes.len() {
        let before = index.checked_sub(1).map(|at| bytes[at]);
        let after = bytes.get(index + GUID_LEN).copied();
        if !before.is_some_and(|byte| byte.is_ascii_alphanumeric())
            && !after.is_some_and(|byte| byte.is_ascii_alphanumeric())
            && guid_shaped(&bytes[index..index + GUID_LEN])
        {
            found.push((index, text[index..index + GUID_LEN].to_ascii_lowercase()));
            index += GUID_LEN;
        } else {
            index += 1;
        }
    }
    found
}

fn guid_shaped(bytes: &[u8]) -> bool {
    bytes.len() == GUID_LEN
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// The lowercase GUID that is the whole of `text`, plain or in braces.
pub(crate) fn whole_guid(text: &str) -> Option<String> {
    let inner = text
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(text);
    guid_shaped(inner.as_bytes()).then(|| inner.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use azuniverse_discovery::{CREDENTIAL_NAMES, CREDENTIAL_QUERY_PARAMETERS};

    use super::{guids, url_credential, whole_guid};

    #[test]
    fn credentials_are_found_by_decoded_name_only() {
        let none: &[String] = &[];
        assert_eq!(url_credential("https://h/x?api-version=1", none), None);
        assert_eq!(url_credential("https://h/x?sig=", none), None);
        assert_eq!(
            url_credential("https://h/x?a=1&SIG=v", none).as_deref(),
            Some("sig")
        );
        assert_eq!(
            url_credential("https://h/x?%2573ig=v", none).as_deref(),
            Some("sig")
        );
        assert_eq!(
            url_credential("go to https://h/cb#state=1&access_token=v now", none).as_deref(),
            Some("access_token")
        );
        assert_eq!(url_credential("no url ? here", none), None);
        assert_eq!(
            url_credential("https://h/x%3Fa=1%26Sig%3Dv", none).as_deref(),
            Some("sig")
        );
        assert_eq!(url_credential("100% sure", none), None);
        assert_eq!(
            url_credential(
                "BlobEndpoint=https://a.blob.core.windows.net;SharedAccessSignature=sv=1&sig=v",
                none
            )
            .as_deref(),
            Some("sharedaccesssignature")
        );
        assert_eq!(
            url_credential("AccountName=a;AccountKey=v;EndpointSuffix=x", none).as_deref(),
            Some("accountkey")
        );
        assert_eq!(
            url_credential("sv=2022-11-02&ss=b&sig=v", none).as_deref(),
            Some("sig")
        );
        assert_eq!(
            url_credential(
                "Endpoint=sb://n/;SharedAccessKeyName=r;SharedAccessKey=v",
                none
            )
            .as_deref(),
            Some("sharedaccesskey")
        );
        assert_eq!(url_credential("AccountName=a;EndpointSuffix=x", none), None);
        assert_eq!(url_credential("key=team", none), None);
        let declared = ["x-custom".to_owned()];
        assert_eq!(
            url_credential("/p?X-Custom=v", &declared).as_deref(),
            Some("x-custom")
        );
    }

    #[test]
    fn every_listed_parameter_is_found_in_any_case_and_encoding() {
        let none: &[String] = &[];
        for name in CREDENTIAL_NAMES.iter().chain(CREDENTIAL_QUERY_PARAMETERS) {
            let encoded: String = name.bytes().map(|b| format!("%{b:02X}")).collect();
            let twice: String = encoded.replace('%', "%25");
            for written in [
                (*name).to_owned(),
                name.to_ascii_uppercase(),
                encoded,
                twice,
            ] {
                for url in [
                    format!("https://h/p?a=1&{written}=SECRET"),
                    format!("https://h/cb#{written}=SECRET"),
                ] {
                    let found = url_credential(&url, none);
                    assert_eq!(found.as_deref(), Some(*name), "{url}");
                }
            }
            let prefixed = format!("https://h/p?x{name}=v&{name}x=v");
            assert_eq!(url_credential(&prefixed, none), None, "{prefixed}");
        }
    }

    #[test]
    fn guids_are_found_at_boundaries_in_any_case() {
        let guid = "0F8FAD5B-D9CB-469F-A165-70867728950E";
        let text = format!("/s/{guid}/x {{{guid}}} a{guid}");
        let found = guids(&text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], (3, guid.to_ascii_lowercase()));
        assert_eq!(found[1].0, 3 + 36 + 4);
        assert_eq!(
            whole_guid(&format!("{{{guid}}}")),
            Some(guid.to_ascii_lowercase())
        );
        assert_eq!(whole_guid("x"), None);
    }
}
