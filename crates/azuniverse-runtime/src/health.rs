//! Component health behind `/healthz`, `/readyz` and `/status`.
//!
//! Extracted from Azuifer v0.4.0's `src/health.rs` (ADR-0078 Phase 2). It has
//! the shape of Microsoft Oxidizer's `process_health` aggregation contract,
//! which is not yet published on crates.io (`deny.toml` denies git sources);
//! once it is, this module can be backed by it without changing handlers.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use serde_json::{Value, json};

/// A shared readiness flag for `GET /readyz`. Starts not ready.
#[derive(Debug, Clone, Default)]
pub struct Readiness(Arc<AtomicBool>);

impl Readiness {
    /// A flag that reports not ready until [`Self::set_ready`] is called.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets whether the product is ready to serve traffic.
    pub fn set_ready(&self, ready: bool) {
        self.0.store(ready, Ordering::SeqCst);
    }

    /// Whether the product is ready.
    pub fn is_ready(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The health of a component, or the worst across components.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthStatus {
    /// Working normally.
    Healthy,
    /// Working with reduced function, such as cached keys.
    Degraded,
    /// Not working.
    Unhealthy,
}

impl HealthStatus {
    /// The more severe of two statuses.
    pub const fn worst(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unhealthy, _) | (_, Self::Unhealthy) => Self::Unhealthy,
            (Self::Degraded, _) | (_, Self::Degraded) => Self::Degraded,
            (Self::Healthy, Self::Healthy) => Self::Healthy,
        }
    }

    /// Whether the instance may keep serving traffic: anything but unhealthy.
    pub const fn is_serving(self) -> bool {
        !matches!(self, Self::Unhealthy)
    }

    /// `healthy`, `degraded` or `unhealthy`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Unhealthy => "unhealthy",
        }
    }
}

impl fmt::Display for HealthStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One component's health.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentReport {
    /// The component, such as `admin` or `sqlite`.
    pub name: &'static str,
    /// Its status.
    pub status: HealthStatus,
    /// Why it is not healthy. Must not contain secrets.
    pub detail: Option<String>,
}

impl ComponentReport {
    /// A healthy component.
    pub fn healthy(name: &'static str) -> Self {
        Self {
            name,
            status: HealthStatus::Healthy,
            detail: None,
        }
    }

    /// A degraded component.
    pub fn degraded(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: HealthStatus::Degraded,
            detail: Some(detail.into()),
        }
    }

    /// An unhealthy component.
    pub fn unhealthy(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: HealthStatus::Unhealthy,
            detail: Some(detail.into()),
        }
    }
}

/// The worst status across components, and each component's report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    /// The aggregate status; healthy with no components.
    pub status: HealthStatus,
    /// Reports in registration order.
    pub components: Vec<ComponentReport>,
}

impl HealthReport {
    /// The report as JSON for `/status`.
    pub fn to_json(&self) -> Value {
        let components: Vec<Value> = self
            .components
            .iter()
            .map(|component| {
                json!({
                    "name": component.name,
                    "status": component.status.as_str(),
                    "detail": component.detail,
                })
            })
            .collect();
        json!({ "status": self.status.as_str(), "components": components })
    }
}

/// A component health check. Called per probe request; keep it cheap and
/// non-blocking.
pub trait HealthProbe: Send + Sync {
    /// The component's current health.
    fn check(&self) -> ComponentReport;
}

struct BoundComponentProbe {
    name: &'static str,
}

impl HealthProbe for BoundComponentProbe {
    fn check(&self) -> ComponentReport {
        ComponentReport::healthy(self.name)
    }
}

/// Aggregates component probes. Clones share probes.
#[derive(Clone, Default)]
pub struct HealthRegistry {
    probes: Arc<RwLock<Vec<Arc<dyn HealthProbe>>>>,
}

impl fmt::Debug for HealthRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HealthRegistry")
            .field("probes", &self.read().len())
            .finish()
    }
}

impl HealthRegistry {
    /// An empty registry, which reports healthy.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a listener or subsystem that is healthy once bound.
    pub fn register_bound(&self, name: &'static str) {
        self.register(Arc::new(BoundComponentProbe { name }));
    }

    /// Registers a probe.
    pub fn register(&self, probe: Arc<dyn HealthProbe>) {
        self.probes
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(probe);
    }

    /// Process liveness across probes.
    pub fn liveness(&self) -> HealthReport {
        self.evaluate()
    }

    /// Service readiness across probes.
    pub fn readiness(&self) -> HealthReport {
        self.evaluate()
    }

    fn read(&self) -> Vec<Arc<dyn HealthProbe>> {
        self.probes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn evaluate(&self) -> HealthReport {
        let probes = self.read();
        let mut status = HealthStatus::Healthy;
        let mut components = Vec::with_capacity(probes.len());
        for probe in probes {
            let report = probe.check();
            status = status.worst(report.status);
            components.push(report);
        }
        HealthReport { status, components }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedProbe(ComponentReport);

    impl HealthProbe for FixedProbe {
        fn check(&self) -> ComponentReport {
            self.0.clone()
        }
    }

    #[test]
    fn health_registry_aggregates_worst_component_status() {
        let registry = HealthRegistry::new();
        assert_eq!(
            registry.liveness().status,
            HealthStatus::Healthy,
            "empty is healthy"
        );
        registry.register_bound("admin");
        registry.register_bound("store");
        assert_eq!(registry.liveness().status, HealthStatus::Healthy);
        assert!(registry.readiness().status.is_serving());

        registry.register(Arc::new(FixedProbe(ComponentReport::degraded(
            "jwks",
            "using cached keys",
        ))));
        let degraded = registry.clone().readiness();
        assert_eq!(degraded.status, HealthStatus::Degraded);
        assert!(degraded.status.is_serving());
        assert_eq!(degraded.components.len(), 3);

        registry.register(Arc::new(FixedProbe(ComponentReport::unhealthy(
            "sqlite",
            "store unavailable",
        ))));
        let unhealthy = registry.readiness();
        assert_eq!(unhealthy.status, HealthStatus::Unhealthy);
        assert!(!unhealthy.status.is_serving());
        assert_eq!(
            unhealthy.to_json()["components"][3],
            json!({ "name": "sqlite", "status": "unhealthy", "detail": "store unavailable" })
        );
        assert_eq!(format!("{registry:?}"), "HealthRegistry { probes: 4 }");
    }

    #[test]
    fn worst_is_commutative_and_ordered() {
        use HealthStatus::{Degraded, Healthy, Unhealthy};
        for (a, b, worst) in [
            (Healthy, Healthy, Healthy),
            (Healthy, Degraded, Degraded),
            (Degraded, Unhealthy, Unhealthy),
            (Healthy, Unhealthy, Unhealthy),
        ] {
            assert_eq!(a.worst(b), worst);
            assert_eq!(b.worst(a), worst);
        }
        assert_eq!(Healthy.to_string(), "healthy");
        assert_eq!(Degraded.to_string(), "degraded");
        assert_eq!(Unhealthy.to_string(), "unhealthy");
    }
}
