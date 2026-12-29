use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{PoisonError, RwLock},
};

use serde::{Deserialize, Serialize};

use crate::{DiscoveryError, Secret, endpoint_port, validate_value};

const MAX_PRODUCTS: usize = 64;
const MAX_ENTRIES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointEntry {
    pub name: String,
    pub url: String,
    pub port: u16,
}

/// Private input for registration. Deliberately does not implement `Serialize`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionStringEntry {
    pub env: String,
    value: Secret,
}

impl ConnectionStringEntry {
    pub fn new(env: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            env: env.into(),
            value: Secret(value.into()),
        }
    }
}

/// JSON registration input. Validate through `ServiceRegistry::register`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceAnnouncement {
    pub name: String,
    pub admin_url: String,
    #[serde(default)]
    pub endpoints: Vec<EndpointEntry>,
    #[serde(default)]
    pub connection_strings: Vec<ConnectionStringEntry>,
    /// The bearer token the host sends to this service's admin API
    /// (ADR-0031). It never enters a snapshot or an environment export.
    #[serde(default)]
    pub admin_token: Option<Secret>,
}

/// Where the host reaches one service's admin API, with its token.
#[derive(Debug, Clone)]
pub struct AdminTarget {
    pub name: String,
    pub admin_url: String,
    pub admin_token: Option<Secret>,
}

impl AdminTarget {
    /// The `Authorization` header value, when the service gave a token.
    pub fn bearer(&self) -> Option<String> {
        self.admin_token
            .as_ref()
            .map(|token| format!("Bearer {}", token.expose()))
    }
}

/// Public metadata only. Connection-string values never enter this type.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ServiceSnapshot {
    pub name: String,
    pub admin_url: String,
    pub endpoints: Vec<EndpointEntry>,
    pub connection_string_env: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ServicesSnapshot {
    pub services: Vec<ServiceSnapshot>,
}

#[derive(Default)]
pub struct ServiceRegistry {
    /// Stays usable after a panic: an announcement is checked first, and then added or removed
    /// in one step.
    services: RwLock<BTreeMap<String, ServiceAnnouncement>>,
}

impl ServiceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates and atomically inserts or replaces one announcement. Returns whether it
    /// replaced another. No different service may claim the same environment variable.
    pub fn register(&self, mut announcement: ServiceAnnouncement) -> Result<bool, DiscoveryError> {
        let env = validate(&announcement)?;
        announcement
            .endpoints
            .sort_unstable_by(|a, b| a.name.cmp(&b.name));
        announcement
            .connection_strings
            .sort_unstable_by(|a, b| a.env.cmp(&b.env));
        let mut services = self
            .services
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if services.len() >= MAX_PRODUCTS && !services.contains_key(&announcement.name) {
            return Err(DiscoveryError::Capacity);
        }
        if services
            .values()
            .filter(|other| other.name != announcement.name)
            .any(|other| {
                other
                    .connection_strings
                    .iter()
                    .any(|entry| env.contains(entry.env.as_str()))
            })
        {
            return Err(DiscoveryError::DuplicateEnvironment);
        }
        Ok(services
            .insert(announcement.name.clone(), announcement)
            .is_some())
    }

    pub fn deregister(&self, name: &str) -> Result<bool, DiscoveryError> {
        validate_name(name)?;
        let mut services = self
            .services
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(services.remove(name).is_some())
    }

    pub fn snapshot(&self) -> Result<ServicesSnapshot, DiscoveryError> {
        let services = self.services.read().unwrap_or_else(PoisonError::into_inner);
        Ok(ServicesSnapshot {
            services: services
                .values()
                .map(|announcement| ServiceSnapshot {
                    name: announcement.name.clone(),
                    admin_url: announcement.admin_url.clone(),
                    endpoints: announcement.endpoints.clone(),
                    connection_string_env: announcement
                        .connection_strings
                        .iter()
                        .map(|entry| entry.env.clone())
                        .collect(),
                })
                .collect(),
        })
    }

    /// Where to reach every registered admin API, with its token.
    pub fn admin_targets(&self) -> Vec<AdminTarget> {
        let services = self.services.read().unwrap_or_else(PoisonError::into_inner);
        services.values().map(admin_target).collect()
    }

    /// Where to reach `name`'s admin API, with its token. The name is
    /// compared without regard to case.
    pub fn admin_target(&self, name: &str) -> Option<AdminTarget> {
        let services = self.services.read().unwrap_or_else(PoisonError::into_inner);
        services
            .values()
            .find(|service| service.name.eq_ignore_ascii_case(name))
            .map(admin_target)
    }

    pub(crate) fn connection_strings(&self) -> Result<BTreeMap<String, Secret>, DiscoveryError> {
        let services = self.services.read().unwrap_or_else(PoisonError::into_inner);
        Ok(services
            .values()
            .flat_map(|service| {
                service
                    .connection_strings
                    .iter()
                    .map(|entry| (entry.env.clone(), entry.value.clone()))
            })
            .collect())
    }
}

fn admin_target(service: &ServiceAnnouncement) -> AdminTarget {
    AdminTarget {
        name: service.name.clone(),
        admin_url: service.admin_url.clone(),
        admin_token: service.admin_token.clone(),
    }
}

fn validate_name(name: &str) -> Result<(), DiscoveryError> {
    if name.is_empty()
        || name.len() > 64
        || !name.as_bytes()[0].is_ascii_lowercase()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(DiscoveryError::InvalidName);
    }
    Ok(())
}

fn validate(announcement: &ServiceAnnouncement) -> Result<BTreeSet<String>, DiscoveryError> {
    validate_name(&announcement.name)?;
    endpoint_port(&announcement.admin_url)?;
    if let Some(token) = &announcement.admin_token {
        validate_value(token.expose())?;
    }
    if announcement.endpoints.len() > MAX_ENTRIES
        || announcement.connection_strings.len() > MAX_ENTRIES
    {
        return Err(DiscoveryError::Capacity);
    }
    let mut names = BTreeSet::new();
    for endpoint in &announcement.endpoints {
        validate_name(&endpoint.name)?;
        if endpoint_port(&endpoint.url)? != endpoint.port {
            return Err(DiscoveryError::PortMismatch);
        }
        if !names.insert(&endpoint.name) {
            return Err(DiscoveryError::DuplicateEndpoint);
        }
    }
    let mut env = BTreeSet::new();
    for entry in &announcement.connection_strings {
        let name = &entry.env;
        if !is_allowed_env_name(name) {
            return Err(DiscoveryError::InvalidEnvironmentName);
        }
        validate_value(&entry.value.0)?;
        if !env.insert(name.clone()) {
            return Err(DiscoveryError::DuplicateEnvironment);
        }
    }
    Ok(env)
}

fn is_allowed_env_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 128
        || !name.as_bytes()[0].is_ascii_uppercase()
        || !name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        return false;
    }
    name.ends_with("_CONNECTION_STRING")
        || matches!(
            name,
            "IDENTITY_ENDPOINT" | "IDENTITY_HEADER" | "SSL_CERT_FILE"
        )
        || [
            "AZUIFER_",
            "AZCIPHER_",
            "AZBUS_",
            "AZGUARD_",
            "AZCRATE_",
            "AZUNIVERSE_",
            "AZURE_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    #[test]
    fn products_stay_registered_after_a_panic_under_the_lock() -> Result<(), DiscoveryError> {
        let registry = ServiceRegistry::new();
        let announce = |name: &str| ServiceAnnouncement {
            name: name.to_owned(),
            admin_url: "http://127.0.0.1:10021".to_owned(),
            endpoints: Vec::new(),
            connection_strings: Vec::new(),
            admin_token: None,
        };
        assert!(!registry.register(announce("azcipher"))?);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _services = registry.services.write();
            resume_unwind(Box::new("expected"));
        }));
        assert!(panicked.is_err() && registry.services.is_poisoned());

        assert_eq!(registry.snapshot()?.services[0].name, "azcipher");
        assert!(registry.connection_strings()?.is_empty());
        assert!(!registry.register(announce("azguard"))?);
        assert!(registry.deregister("azcipher")?);
        Ok(())
    }
}
