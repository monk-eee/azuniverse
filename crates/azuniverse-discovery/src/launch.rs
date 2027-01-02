//! Launch entries: the options `azuniverse up` passes a product beyond those every
//! product takes (ADR-0033). An entry is data about a product's command line; the
//! host applies every entry the same way.

/// The options `up` passes one product.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchProfile {
    /// The executable, as named in `docs/family.toml`.
    pub name: &'static str,
    /// How the product takes a certificate issued by the host's local CA.
    pub tls: Option<TlsLaunch>,
    /// How the product trusts tokens from the host's local issuer.
    pub issuer: Option<IssuerLaunch>,
    /// Values the user passes with `up --product-setting <name>.<key>=<value>`.
    pub settings: &'static [LaunchSetting],
}

/// A product that serves HTTPS with a PEM certificate and key supplied by path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsLaunch {
    /// The option that takes the certificate chain file.
    pub cert_flag: &'static str,
    /// The option that takes the private key file.
    pub key_flag: &'static str,
    /// Names the certificate covers besides `localhost`, `127.0.0.1` and `::1`.
    /// Each is `localhost`, under `.localhost`, or a one-label wildcard under it.
    pub names: &'static [&'static str],
}

/// A product that validates bearer tokens against a JWKS URL and issuer. With
/// the host's issuer running, `up` passes `args`, then `<jwks_url_flag>=<host>/jwks`
/// and `<issuer_flag>=<host issuer>`, and the Workbench answers the product's
/// standard `Bearer` challenge with a token from that issuer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IssuerLaunch {
    /// Options that switch the product to JWKS validation.
    pub args: &'static [&'static str],
    /// The option that takes the JWKS URL.
    pub jwks_url_flag: &'static str,
    /// The option that takes an accepted `iss` value.
    pub issuer_flag: &'static str,
}

/// One value a product needs from the user, passed as `<flag> <value>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchSetting {
    pub key: &'static str,
    pub flag: &'static str,
    /// Without a required value, `up` skips the product rather than start it.
    pub required: bool,
    /// What the value is, for messages.
    pub help: &'static str,
    /// A value to show in messages.
    pub example: &'static str,
}

/// The launch entries for family products that need more than the common options.
pub static LAUNCH_PROFILES: &[LaunchProfile] = &[
    LaunchProfile {
        name: "azcipher",
        tls: Some(TlsLaunch {
            cert_flag: "--tls-cert",
            key_flag: "--tls-key",
            names: &["*.vault.localhost", "*.vault.azcipher.localhost"],
        }),
        issuer: Some(IssuerLaunch {
            args: &["--auth=jwks"],
            jwks_url_flag: "--jwks-url",
            issuer_flag: "--jwks-issuer",
        }),
        settings: &[LaunchSetting {
            key: "name-suffix",
            flag: "--name-suffix",
            required: false,
            help: "the DNS suffix of vault hosts; also pass --tls-name azcipher=*.vault.<suffix>",
            example: "dev.localhost",
        }],
    },
    LaunchProfile {
        name: "azcrate",
        tls: Some(TlsLaunch {
            cert_flag: "--tls-cert",
            key_flag: "--tls-key",
            names: &[],
        }),
        issuer: None,
        settings: &[LaunchSetting {
            key: "registry",
            flag: "--registry",
            required: true,
            help: "the origin of the upstream OCI registry",
            example: "http://127.0.0.1:5000",
        }],
    },
];

/// The launch entry for `name`, if it has one.
pub fn find_launch_profile(name: &str) -> Option<&'static LaunchProfile> {
    LAUNCH_PROFILES.iter().find(|profile| profile.name == name)
}

/// Whether `name` may go in a host-issued product certificate: a loopback
/// address, `localhost`, a name under `.localhost`, or a one-label wildcard
/// under `.localhost`. Other names would let the local CA vouch for real hosts.
pub fn is_local_tls_name(name: &str) -> bool {
    if let Ok(address) = name.parse::<std::net::IpAddr>() {
        return address.is_loopback();
    }
    let name = name.to_ascii_lowercase();
    let domain = name.strip_prefix("*.").unwrap_or(&name);
    let labels_valid = domain.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    });
    let local = if domain.len() == name.len() {
        domain == "localhost" || domain.ends_with(".localhost")
    } else {
        domain.ends_with(".localhost")
    };
    name.len() <= 253 && labels_valid && local
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_unique_and_name_only_local_hosts() {
        for (index, profile) in LAUNCH_PROFILES.iter().enumerate() {
            assert!(
                find_launch_profile(profile.name)
                    .is_some_and(|found| std::ptr::eq(found, &LAUNCH_PROFILES[index]))
            );
            for name in profile.tls.iter().flat_map(|tls| tls.names) {
                assert!(is_local_tls_name(name), "{}: {name}", profile.name);
            }
            for flag in profile.issuer.iter().flat_map(|issuer| {
                issuer
                    .args
                    .iter()
                    .chain([&issuer.jwks_url_flag, &issuer.issuer_flag])
            }) {
                assert!(flag.starts_with("--"), "{}: {flag}", profile.name);
            }
            for (position, setting) in profile.settings.iter().enumerate() {
                assert!(setting.flag.starts_with("--"));
                assert!(
                    profile.settings[..position]
                        .iter()
                        .all(|other| other.key != setting.key)
                );
            }
        }
        assert!(find_launch_profile("azuifer").is_none());
    }

    #[test]
    fn only_loopback_and_localhost_names_are_local() {
        for name in [
            "localhost",
            "127.0.0.1",
            "::1",
            "a.localhost",
            "*.vault.dev.localhost",
            "Demo.Vault.LOCALHOST",
        ] {
            assert!(is_local_tls_name(name), "{name}");
        }
        for name in [
            "",
            "*.localhost",
            "vault.azure.net",
            "*.vault.azure.net",
            "localhost.example",
            "a..localhost",
            "-a.localhost",
            "a.*.localhost",
            "192.0.2.1",
            "0.0.0.0",
            "evil.com/.localhost",
        ] {
            assert!(!is_local_tls_name(name), "{name}");
        }
    }
}
