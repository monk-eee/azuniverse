/// Azure host names, in the public and sovereign clouds, that a local
/// emulator stands in for.
///
/// A host belongs to an entry when it equals the entry or ends with `.` and
/// the entry. This is the platform's only list of real-cloud host names:
/// seed imports refuse or rewrite URLs on them, and the test kit's sanitizer
/// redacts them from recordings. It names hosts, not what services do there.
pub const PUBLIC_CLOUD_HOSTS: &[&str] = &[
    // Azure public cloud.
    "core.windows.net",
    "blob.core.windows.net",
    "dfs.core.windows.net",
    "file.core.windows.net",
    "queue.core.windows.net",
    "table.core.windows.net",
    "web.core.windows.net",
    "storage.azure.com",
    "storage.azure.net",
    "vault.azure.net",
    "managedhsm.azure.net",
    "servicebus.windows.net",
    "azurecr.io",
    "documents.azure.com",
    "table.cosmos.azure.com",
    "azconfig.io",
    "eventgrid.azure.net",
    "azurewebsites.net",
    "database.windows.net",
    "redis.cache.windows.net",
    "openai.azure.com",
    "cognitiveservices.azure.com",
    "search.windows.net",
    "azure-api.net",
    "azure-devices.net",
    "service.signalr.net",
    "login.microsoftonline.com",
    "login.windows.net",
    "login.microsoft.com",
    "sts.windows.net",
    "management.azure.com",
    "graph.microsoft.com",
    "graph.windows.net",
    // Azure Government.
    "core.usgovcloudapi.net",
    "blob.core.usgovcloudapi.net",
    "dfs.core.usgovcloudapi.net",
    "file.core.usgovcloudapi.net",
    "queue.core.usgovcloudapi.net",
    "table.core.usgovcloudapi.net",
    "web.core.usgovcloudapi.net",
    "storage.usgovcloudapi.net",
    "vault.usgovcloudapi.net",
    "managedhsm.usgovcloudapi.net",
    "servicebus.usgovcloudapi.net",
    "azurecr.us",
    "documents.azure.us",
    "azconfig.azure.us",
    "eventgrid.azure.us",
    "azurewebsites.us",
    "database.usgovcloudapi.net",
    "redis.cache.usgovcloudapi.net",
    "openai.azure.us",
    "cognitiveservices.azure.us",
    "search.azure.us",
    "azure-api.us",
    "azure-devices.us",
    "signalr.azure.us",
    "login.microsoftonline.us",
    "management.usgovcloudapi.net",
    "graph.microsoft.us",
    "dod-graph.microsoft.us",
    // Azure operated by 21Vianet (China).
    "core.chinacloudapi.cn",
    "blob.core.chinacloudapi.cn",
    "dfs.core.chinacloudapi.cn",
    "file.core.chinacloudapi.cn",
    "queue.core.chinacloudapi.cn",
    "table.core.chinacloudapi.cn",
    "web.core.chinacloudapi.cn",
    "storage.chinacloudapi.cn",
    "vault.azure.cn",
    "managedhsm.azure.cn",
    "servicebus.chinacloudapi.cn",
    "azurecr.cn",
    "documents.azure.cn",
    "azconfig.azure.cn",
    "eventgrid.azure.cn",
    "chinacloudsites.cn",
    "database.chinacloudapi.cn",
    "redis.cache.chinacloudapi.cn",
    "cognitiveservices.azure.cn",
    "search.azure.cn",
    "azure-api.cn",
    "azure-devices.cn",
    "signalr.azure.cn",
    "login.chinacloudapi.cn",
    "login.partner.microsoftonline.cn",
    "sts.chinacloudapi.cn",
    "management.chinacloudapi.cn",
    "microsoftgraph.chinacloudapi.cn",
    // Azure Germany, closed in 2021; exported data can still name it.
    "core.cloudapi.de",
    "vault.microsoftazure.de",
    "servicebus.cloudapi.de",
    "database.cloudapi.de",
    "login.microsoftonline.de",
    "management.microsoftazure.de",
    "graph.cloudapi.de",
];

/// The longest [`PUBLIC_CLOUD_HOSTS`] entry that the host name `host` equals
/// or ends with after a `.`, compared case-insensitively, with the labels in
/// front of it, such as an account name, without their final `.`.
///
/// `host` is a bare host name: no scheme, user information or port. One
/// trailing `.` is ignored.
pub fn match_public_cloud_host(host: &str) -> Option<(&'static str, &str)> {
    let host = host.strip_suffix('.').unwrap_or(host);
    PUBLIC_CLOUD_HOSTS
        .iter()
        .copied()
        .filter_map(|known| {
            let split = host.len().checked_sub(known.len())?;
            let (prefix, tail) = (host.get(..split)?, host.get(split..)?);
            if !tail.eq_ignore_ascii_case(known) {
                return None;
            }
            if prefix.is_empty() {
                Some((known, prefix))
            } else {
                prefix
                    .strip_suffix('.')
                    .filter(|labels| !labels.is_empty())
                    .map(|labels| (known, labels))
            }
        })
        .max_by_key(|(known, _)| known.len())
}

/// The longest [`PUBLIC_CLOUD_HOSTS`] entry that appears anywhere in `text`
/// as a whole host name or its last labels, compared case-insensitively:
/// in a URL of any scheme, in a connection string or on its own.
///
/// An entry counts when the character before it is not a letter, digit or
/// `-`, and the characters after it don't continue the host name, so
/// `acct.blob.core.windows.net` and `EndpointSuffix=core.windows.net` count
/// but `notcore.windows.net` and `core.windows.net.example` don't.
pub fn find_public_cloud_host(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let label = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
    PUBLIC_CLOUD_HOSTS
        .iter()
        .copied()
        .filter(|known| {
            lower.match_indices(known).any(|(start, _)| {
                let end = start + known.len();
                let starts = start == 0 || !label(bytes[start - 1]);
                let ends = match bytes.get(end) {
                    None => true,
                    Some(b'.') => !bytes.get(end + 1).copied().is_some_and(label),
                    Some(&next) => !label(next),
                };
                starts && ends
            })
        })
        .max_by_key(|known| known.len())
}

#[cfg(test)]
mod tests {
    use super::{PUBLIC_CLOUD_HOSTS, find_public_cloud_host, match_public_cloud_host};

    #[test]
    fn entries_are_unique_lowercase_host_names() {
        let mut seen = std::collections::BTreeSet::new();
        for host in PUBLIC_CLOUD_HOSTS {
            assert!(seen.insert(*host), "{host} is listed twice");
            assert!(
                host.contains('.')
                    && !host.starts_with('.')
                    && !host.ends_with('.')
                    && host.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b"-.".contains(&b)),
                "{host}"
            );
        }
    }

    #[test]
    fn hosts_match_by_whole_labels_and_the_longest_entry_wins() {
        assert_eq!(
            match_public_cloud_host("Acct.Blob.Core.Windows.Net."),
            Some(("blob.core.windows.net", "Acct"))
        );
        assert_eq!(
            match_public_cloud_host("core.windows.net"),
            Some(("core.windows.net", ""))
        );
        assert_eq!(
            match_public_cloud_host("a.b.vault.usgovcloudapi.net"),
            Some(("vault.usgovcloudapi.net", "a.b"))
        );
        assert_eq!(match_public_cloud_host("notcore.windows.net"), None);
        assert_eq!(match_public_cloud_host(".core.windows.net"), None);
        assert_eq!(match_public_cloud_host("example.com"), None);
    }

    #[test]
    fn hosts_are_found_in_any_text_only_as_whole_host_names() {
        for (text, found) in [
            (
                "https://acct.blob.core.windows.net/c",
                Some("blob.core.windows.net"),
            ),
            (
                "Endpoint=sb://ns.SERVICEBUS.windows.net/;x=y",
                Some("servicebus.windows.net"),
            ),
            (
                "AccountName=a;EndpointSuffix=core.chinacloudapi.cn",
                Some("core.chinacloudapi.cn"),
            ),
            (
                "see login.microsoftonline.us.",
                Some("login.microsoftonline.us"),
            ),
            ("notcore.windows.net", None),
            ("core.windows.net.example", None),
            ("core.windows.netx", None),
            ("nothing here", None),
        ] {
            assert_eq!(find_public_cloud_host(text), found, "{text}");
        }
        for host in PUBLIC_CLOUD_HOSTS {
            assert_eq!(
                match_public_cloud_host(host).map(|(known, _)| known),
                Some(*host)
            );
            assert!(
                find_public_cloud_host(&format!("x.{host}/")).is_some(),
                "{host}"
            );
        }
    }
}
