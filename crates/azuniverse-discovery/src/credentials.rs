/// Names whose value is a credential wherever they appear: as an HTTP header,
/// a JSON or TOML key, a URL query or fragment parameter, or a connection
/// string key. Lowercase; compare a lowercased name.
///
/// This is the platform's only list of credential names: seed imports refuse
/// values under them, and the test kit's sanitizer redacts them from
/// recordings.
pub const CREDENTIAL_NAMES: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "proxy_authorization",
    "cookie",
    "set-cookie",
    "set_cookie",
    "sig",
    "signature",
    "sas",
    "sastoken",
    "token",
    "access_token",
    "access-token",
    "admin_token",
    "admin-token",
    "x-azuniverse-upstream-authorization",
    "refresh_token",
    "refresh-token",
    "id_token",
    "id-token",
    "key",
    "accountkey",
    "account_key",
    "account-key",
    "sharedaccesskey",
    "sharedaccesssignature",
    "secret",
    "client_secret",
    "client-secret",
    "password",
    "pwd",
    "private_key",
    "private-key",
    "api-key",
    "apikey",
    "x-api-key",
    "x_api_key",
    "subscription-key",
    "ocp-apim-subscription-key",
    "x-ms-encryption-key",
    "x_ms_encryption_key",
    "x-ms-copy-source-authorization",
    "x_ms_copy_source_authorization",
    "copysourceauthorization",
    "copy_source_authorization",
    "copy-source-authorization",
];

/// Names whose value is a credential only as a URL query or fragment
/// parameter, such as an OAuth authorization `code`. Elsewhere, for example
/// as the `code` of an error response, they are ordinary data. Lowercase.
pub const CREDENTIAL_QUERY_PARAMETERS: &[&str] = &["code"];

/// Whether the lowercase `name` is in [`CREDENTIAL_NAMES`].
pub fn is_credential_name(name: &str) -> bool {
    CREDENTIAL_NAMES.contains(&name)
}

/// Whether the lowercase `name` is a credential as a URL query, fragment or
/// connection-string parameter: in [`CREDENTIAL_NAMES`] or
/// [`CREDENTIAL_QUERY_PARAMETERS`].
pub fn is_credential_parameter(name: &str) -> bool {
    is_credential_name(name) || CREDENTIAL_QUERY_PARAMETERS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::{CREDENTIAL_NAMES, CREDENTIAL_QUERY_PARAMETERS};

    #[test]
    fn names_are_unique_and_lowercase() {
        let mut seen = std::collections::BTreeSet::new();
        for name in CREDENTIAL_NAMES.iter().chain(CREDENTIAL_QUERY_PARAMETERS) {
            assert!(seen.insert(*name), "{name} is listed twice");
            assert!(
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b"-_".contains(&b)),
                "{name}"
            );
        }
    }
}
