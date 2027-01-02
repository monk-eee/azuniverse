//! The options `up` passes each product from its launch entry (ADR-0033): user
//! settings, a short-lived certificate from the host's local CA, and trust in
//! the host's token issuer.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use azuniverse_clock::{Clock as _, SystemClock};
use azuniverse_discovery::{IssuerLaunch, find_launch_profile, is_local_tls_name};
use azuniverse_runtime::{prepare_data_dir, write_private_file, write_public_file};
use azuniverse_tls::LocalCa;
use ohno::{AppError, IntoAppError as _};

/// How long a product certificate lasts. `up` issues a new one each time it starts.
pub const LEAF_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The folder under the host data directory for product certificates. Product
/// names can't contain `.`, so no product's own folder can take this name.
pub const LEAF_DIR: &str = "product-tls.d";

/// One product `up` starts, with the options from its launch entry.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub name: String,
    /// Settings, as `--flag=value`, so a value is never read as an option.
    pub settings: Vec<String>,
    pub tls: Option<TlsPlan>,
    /// How the product trusts the host's token issuer, if it can.
    pub issuer: Option<IssuerLaunch>,
}

/// A certificate to issue and the options that pass it.
#[derive(Debug, PartialEq, Eq)]
pub struct TlsPlan {
    cert_flag: &'static str,
    key_flag: &'static str,
    names: Vec<String>,
}

/// The products to start, and a message for each product skipped.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub launches: Vec<Launch>,
    pub skipped: Vec<String>,
}

/// Matches `--product-setting` and `--tls-name` values to the launch entries of
/// the products in `with`.
///
/// # Errors
///
/// Fails for a malformed value, a product not in `with`, a setting the product's
/// entry doesn't list, a repeated setting, or a name that isn't local.
pub fn plan(with: &[String], settings: &[String], tls_names: &[String]) -> Result<Plan, AppError> {
    let listed = |product: &str, option: &str| {
        if with.iter().any(|name| name == product) {
            Ok(())
        } else {
            Err(ohno::app_err!(
                "{option} names `{product}`, which isn't in --with"
            ))
        }
    };
    let mut values = BTreeMap::new();
    for entry in settings {
        let parsed = entry
            .split_once('=')
            .and_then(|(target, value)| Some((target.split_once('.')?, value)));
        let Some(((product, key), value)) = parsed else {
            return Err(ohno::app_err!(
                "--product-setting `{entry}` needs the form PRODUCT.KEY=VALUE"
            ));
        };
        listed(product, "--product-setting")?;
        let keys = find_launch_profile(product).map_or(&[][..], |profile| profile.settings);
        if !keys.iter().any(|setting| setting.key == key) {
            let known: Vec<&str> = keys.iter().map(|setting| setting.key).collect();
            return Err(if known.is_empty() {
                ohno::app_err!("`{product}` takes no --product-setting")
            } else {
                ohno::app_err!(
                    "`{product}` has no setting `{key}`; it takes {}",
                    known.join(", ")
                )
            });
        }
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err(ohno::app_err!(
                "--product-setting {product}.{key} needs a value without control characters"
            ));
        }
        if values.insert((product, key), value.to_owned()).is_some() {
            return Err(ohno::app_err!(
                "--product-setting {product}.{key} is given twice"
            ));
        }
    }
    let mut extra_names: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for entry in tls_names {
        let Some((product, name)) = entry.split_once('=') else {
            return Err(ohno::app_err!(
                "--tls-name `{entry}` needs the form PRODUCT=NAME"
            ));
        };
        listed(product, "--tls-name")?;
        if find_launch_profile(product).is_none_or(|profile| profile.tls.is_none()) {
            return Err(ohno::app_err!(
                "`{product}` takes no host-issued certificate, so --tls-name can't name it"
            ));
        }
        if !is_local_tls_name(name) {
            return Err(ohno::app_err!(
                "--tls-name `{name}` must be a loopback address, localhost, or a name under .localhost"
            ));
        }
        extra_names
            .entry(product)
            .or_default()
            .push(name.to_ascii_lowercase());
    }

    let mut launches = Vec::new();
    let mut skipped = Vec::new();
    for name in with {
        let Some(profile) = find_launch_profile(name) else {
            launches.push(Launch {
                name: name.clone(),
                settings: Vec::new(),
                tls: None,
                issuer: None,
            });
            continue;
        };
        if let Some(missing) = profile
            .settings
            .iter()
            .find(|setting| setting.required && !values.contains_key(&(name.as_str(), setting.key)))
        {
            skipped.push(format!(
                "product {name}: skipped; it needs --product-setting {name}.{}=<value>, {}, such as {}",
                missing.key, missing.help, missing.example
            ));
            continue;
        }
        let settings = profile
            .settings
            .iter()
            .filter_map(|setting| {
                values
                    .get(&(name.as_str(), setting.key))
                    .map(|value| format!("{}={value}", setting.flag))
            })
            .collect();
        let tls = profile.tls.map(|tls| {
            let mut names: Vec<String> = tls.names.iter().map(|&name| name.to_owned()).collect();
            for extra in extra_names.remove(name.as_str()).unwrap_or_default() {
                if !names.contains(&extra) {
                    names.push(extra);
                }
            }
            TlsPlan {
                cert_flag: tls.cert_flag,
                key_flag: tls.key_flag,
                names,
            }
        });
        launches.push(Launch {
            name: name.clone(),
            settings,
            tls,
            issuer: profile.issuer,
        });
    }
    Ok(Plan { launches, skipped })
}

/// Creates each product's private folder in `data`, then issues each product's
/// certificate from the CA in `data` and writes it, with its key, under
/// [`LEAF_DIR`]. Returns the options that pass the files, in the order of
/// `launches`; a product without a certificate gets none. The CA key never
/// leaves `data`.
///
/// Call it off the async threads.
///
/// # Errors
///
/// Fails when a folder can't be created, the CA can't be loaded, or a
/// certificate can't be issued or written.
pub fn prepare(data: &Path, launches: &[Launch]) -> Result<Vec<Vec<OsString>>, AppError> {
    for launch in launches {
        let folder = data.join(&launch.name);
        prepare_data_dir(&folder)
            .into_app_err_with(|| format!("could not create {}", folder.display()))?;
    }
    if launches.iter().all(|launch| launch.tls.is_none()) {
        return Ok(vec![Vec::new(); launches.len()]);
    }
    let now = SystemClock.now();
    let ca = LocalCa::load_or_create(data, now)
        .into_app_err_with(|| format!("could not load the local CA in {}", data.display()))?;
    let dir = data.join(LEAF_DIR);
    prepare_data_dir(&dir).into_app_err_with(|| format!("could not create {}", dir.display()))?;
    launches
        .iter()
        .map(|launch| {
            let Some(tls) = &launch.tls else {
                return Ok(Vec::new());
            };
            let names: Vec<&str> = tls.names.iter().map(String::as_str).collect();
            let leaf = ca
                .issue_server_for(&names, now, LEAF_LIFETIME)
                .into_app_err_with(|| {
                    format!("could not issue a certificate for `{}`", launch.name)
                })?;
            let cert = certificate_path(data, &launch.name);
            let key = dir.join(format!("{}-key.pem", launch.name));
            write_private_file(&key, leaf.private_key_pem().as_bytes())
                .into_app_err_with(|| format!("could not write {}", key.display()))?;
            write_public_file(&cert, leaf.certificate_pem().as_bytes())
                .into_app_err_with(|| format!("could not write {}", cert.display()))?;
            Ok(vec![
                tls.cert_flag.into(),
                cert.into_os_string(),
                tls.key_flag.into(),
                key.into_os_string(),
            ])
        })
        .collect()
}

/// The options that make a product trust the host's issuer: the entry's
/// switches, then its JWKS URL and `iss` value as `--flag=value`.
pub fn issuer_args(issuer: &IssuerLaunch, identity_url: &str, token_issuer: &str) -> Vec<String> {
    let mut args: Vec<String> = issuer.args.iter().map(|&arg| arg.to_owned()).collect();
    args.push(format!("{}={identity_url}/jwks", issuer.jwks_url_flag));
    args.push(format!("{}={token_issuer}", issuer.issuer_flag));
    args
}

/// Where `up` keeps `name`'s certificate chain in `data`.
pub fn certificate_path(data: &Path, name: &str) -> PathBuf {
    data.join(LEAF_DIR).join(format!("{name}-cert.pem"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|&item| item.to_owned()).collect()
    }

    #[test]
    fn a_product_without_a_required_setting_is_skipped_and_the_rest_start() -> Result<(), AppError>
    {
        let plan = plan(&strings(&["azuifer", "azcrate", "azcipher"]), &[], &[])?;
        let names: Vec<&str> = plan.launches.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["azuifer", "azcipher"]);
        assert_eq!(plan.skipped.len(), 1);
        assert!(
            plan.skipped[0].contains("--product-setting azcrate.registry=<value>"),
            "{}",
            plan.skipped[0]
        );
        assert_eq!(plan.launches[0].tls, None);
        let tls = plan.launches[1]
            .tls
            .as_ref()
            .ok_or_else(|| ohno::app_err!("no TLS"))?;
        assert!(tls.names.contains(&"*.vault.azcipher.localhost".to_owned()));
        let issuer = plan.launches[1]
            .issuer
            .as_ref()
            .ok_or_else(|| ohno::app_err!("no issuer trust"))?;
        assert_eq!(
            issuer_args(
                issuer,
                "http://127.0.0.1:10011",
                "http://127.0.0.1:10011/t/v2.0"
            ),
            [
                "--auth=jwks",
                "--jwks-url=http://127.0.0.1:10011/jwks",
                "--jwks-issuer=http://127.0.0.1:10011/t/v2.0",
            ]
        );
        assert_eq!(plan.launches[0].issuer, None);
        Ok(())
    }

    #[test]
    fn settings_and_names_reach_only_their_product() -> Result<(), AppError> {
        let plan = plan(
            &strings(&["azcrate", "azcipher"]),
            &strings(&[
                "azcrate.registry=http://127.0.0.1:5000",
                "azcipher.name-suffix=dev.localhost",
            ]),
            &strings(&[
                "azcipher=*.vault.DEV.localhost",
                "azcipher=*.vault.dev.localhost",
            ]),
        )?;
        assert!(plan.skipped.is_empty());
        assert_eq!(
            plan.launches[0].settings,
            ["--registry=http://127.0.0.1:5000"]
        );
        assert_eq!(plan.launches[1].settings, ["--name-suffix=dev.localhost"]);
        let names = &plan.launches[1]
            .tls
            .as_ref()
            .ok_or_else(|| ohno::app_err!("no TLS"))?
            .names;
        assert_eq!(
            names
                .iter()
                .filter(|n| *n == "*.vault.dev.localhost")
                .count(),
            1
        );
        assert!(
            !plan.launches[0]
                .tls
                .as_ref()
                .ok_or_else(|| ohno::app_err!("no TLS"))?
                .names
                .contains(&"*.vault.dev.localhost".to_owned())
        );
        Ok(())
    }

    #[test]
    fn mistakes_are_refused_before_anything_starts() {
        let with = strings(&["azcrate", "azuifer"]);
        for (settings, names) in [
            (&["azcrate.registry"][..], &[][..]),
            (&["registry=http://x"], &[]),
            (&["azcipher.name-suffix=a.localhost"], &[]),
            (&["azcrate.upstream=http://x"], &[]),
            (&["azuifer.anything=1"], &[]),
            (&["azcrate.registry="], &[]),
            (&["azcrate.registry=a", "azcrate.registry=b"], &[]),
            (&[], &["azcrate"]),
            (&[], &["azuifer=a.localhost"]),
            (&[], &["azcrate=registry.example.com"]),
            (&[], &["azcipher=a.localhost"]),
        ] {
            assert!(
                plan(&with, &strings(settings), &strings(names)).is_err(),
                "{settings:?} {names:?}"
            );
        }
    }

    #[test]
    fn issued_certificates_chain_to_the_host_ca_and_keep_its_key_home() -> Result<(), AppError> {
        let data = crate::ca::DataDir::open(None)?;
        crate::ca::prepare(&data.path)?;
        let plan = plan(&strings(&["plain", "azcipher"]), &[], &[])?;
        let options = prepare(&data.path, &plan.launches)?;
        assert!(options[0].is_empty());
        assert_eq!(options[1][0], "--tls-cert");
        assert_eq!(options[1][2], "--tls-key");
        let cert = std::fs::read_to_string(certificate_path(&data.path, "azcipher"))
            .into_app_err("read")?;
        let ca = std::fs::read_to_string(data.path.join(crate::ca::PUBLIC_CERT_NAME))
            .into_app_err("read")?;
        assert!(cert.ends_with(&ca), "the chain ends with the host CA");
        let leaves: Vec<_> = std::fs::read_dir(data.path.join(LEAF_DIR))
            .into_app_err("list")?
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(leaves.len(), 2, "{leaves:?}");
        prepare(&data.path, &plan.launches)?;
        let renewed = std::fs::read_to_string(certificate_path(&data.path, "azcipher"))
            .into_app_err("read")?;
        assert_ne!(renewed, cert, "each start issues a new certificate");
        Ok(())
    }
}
