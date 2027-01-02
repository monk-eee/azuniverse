//! Service discovery data, explicit local environment export, the table of
//! real-cloud host names that local services stand in for, the names that
//! carry credentials, and the launch entries `azuniverse up` applies. No HTTP
//! server, process launcher, or secret-bearing public snapshot is provided.

#![forbid(unsafe_code)]

mod credentials;
mod environment;
mod launch;
mod public_cloud;
mod registry;

pub use credentials::{
    CREDENTIAL_NAMES, CREDENTIAL_QUERY_PARAMETERS, is_credential_name, is_credential_parameter,
};
pub use environment::{EnvironmentExport, EnvironmentOptions, IdentityEnvironment, Shell};
pub use launch::{
    IssuerLaunch, LAUNCH_PROFILES, LaunchProfile, LaunchSetting, TlsLaunch, find_launch_profile,
    is_local_tls_name,
};
pub use public_cloud::{PUBLIC_CLOUD_HOSTS, find_public_cloud_host, match_public_cloud_host};
pub use registry::{
    AdminTarget, ConnectionStringEntry, EndpointEntry, ServiceAnnouncement, ServiceRegistry,
    ServiceSnapshot, ServicesSnapshot,
};

use std::{error::Error, fmt};

/// Default port allocations from the platform spec. Announcements carry actual ports,
/// including overrides; the registry does not bind or allocate sockets.
pub mod ports {
    use std::ops::RangeInclusive;

    pub const AZUIFER: RangeInclusive<u16> = 10000..=10009;
    pub const AZUNIVERSE: RangeInclusive<u16> = 10010..=10019;
    pub const AZCIPHER: RangeInclusive<u16> = 10020..=10029;
    pub const EVENT_GRID: RangeInclusive<u16> = 10030..=10039;
    pub const FIRST_FUTURE_BLOCK: u16 = 10040;
    pub const BLOCK_SIZE: u16 = 10;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryError {
    InvalidName,
    InvalidEndpoint,
    PortMismatch,
    InvalidEnvironmentName,
    InvalidEnvironmentValue,
    DuplicateEndpoint,
    DuplicateEnvironment,
    Capacity,
    /// No longer returned: the registry stays usable after a panic.
    RegistryPoisoned,
    CmdUnsupportedValue,
}

impl fmt::Display for DiscoveryError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidName => "invalid service or endpoint name",
            Self::InvalidEndpoint => "invalid HTTP(S) endpoint",
            Self::PortMismatch => "endpoint port does not match its URL",
            Self::InvalidEnvironmentName => "invalid or reserved environment variable name",
            Self::InvalidEnvironmentValue => "invalid environment value",
            Self::DuplicateEndpoint => "duplicate endpoint name",
            Self::DuplicateEnvironment => "environment variable already registered",
            Self::Capacity => "discovery capacity exceeded",
            Self::RegistryPoisoned => "discovery registry lock is poisoned",
            Self::CmdUnsupportedValue => {
                "value cannot be represented safely in the supported CMD format"
            }
        })
    }
}

impl Error for DiscoveryError {}

/// A value that never appears in `Debug` output or in a snapshot.
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

use serde::Deserialize;

impl Secret {
    /// Wraps `value`.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value, for the one place that has to send it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("REDACTED")
    }
}

fn validate_value(value: &str) -> Result<(), DiscoveryError> {
    if value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(DiscoveryError::InvalidEnvironmentValue);
    }
    Ok(())
}

fn endpoint_port(url: &str) -> Result<u16, DiscoveryError> {
    if url.len() > 2048 {
        return Err(DiscoveryError::InvalidEndpoint);
    }
    let uri = url
        .parse::<http::Uri>()
        .map_err(|_| DiscoveryError::InvalidEndpoint)?;
    let default = match uri.scheme_str() {
        Some("http") => 80,
        Some("https") => 443,
        _ => return Err(DiscoveryError::InvalidEndpoint),
    };
    let authority = uri.authority().ok_or(DiscoveryError::InvalidEndpoint)?;
    if authority.host().is_empty()
        || authority.as_str().contains('@')
        || uri.query().is_some()
        || url.contains('#')
    {
        return Err(DiscoveryError::InvalidEndpoint);
    }
    match (authority.port(), authority.port_u16()) {
        (_, Some(port)) if port != 0 => Ok(port),
        (None, None) if !authority.as_str().ends_with(':') => Ok(default),
        _ => Err(DiscoveryError::InvalidEndpoint),
    }
}
