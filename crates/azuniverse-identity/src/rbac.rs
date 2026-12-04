use std::collections::{BTreeMap, BTreeSet};

/// The wildcard operation a role may grant.
pub const ANY_OPERATION: &str = "*";

/// The result of an authorization check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// RBAC is off; the product's other checks decide.
    NotEnforced,
    /// A role grants the operation.
    Allowed,
    /// No role grants the operation.
    Denied,
}

impl Decision {
    /// Whether the request may proceed.
    pub fn permits(self) -> bool {
        !matches!(self, Self::Denied)
    }
}

/// Optional role-based authorization over a product-owned table of roles and
/// the operations each allows. Off unless built with [`Self::enforcing`].
/// Role names compare case-insensitively; operation names exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rbac {
    table: Option<BTreeMap<String, BTreeSet<String>>>,
}

impl Rbac {
    /// RBAC that enforces nothing.
    pub fn off() -> Self {
        Self::default()
    }

    /// RBAC over `roles`: pairs of a role and the operations it allows.
    /// [`ANY_OPERATION`] allows everything.
    pub fn enforcing<R, O, S>(roles: R) -> Self
    where
        R: IntoIterator<Item = (S, O)>,
        O: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut table: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (role, operations) in roles {
            table
                .entry(role.into().to_lowercase())
                .or_default()
                .extend(operations.into_iter().map(Into::into));
        }
        Self { table: Some(table) }
    }

    /// Whether RBAC is enforced.
    pub fn is_enforced(&self) -> bool {
        self.table.is_some()
    }

    /// Decides whether any of `caller_roles` allows `operation`. Pass
    /// [`crate::Principal::trusted_roles`] or roles from seed data.
    pub fn evaluate(&self, caller_roles: &[String], operation: &str) -> Decision {
        let Some(table) = &self.table else {
            return Decision::NotEnforced;
        };
        let allowed = caller_roles.iter().any(|role| {
            table.get(&role.to_lowercase()).is_some_and(|operations| {
                operations.contains(operation) || operations.contains(ANY_OPERATION)
            })
        });
        if allowed {
            Decision::Allowed
        } else {
            Decision::Denied
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn table() -> Rbac {
        Rbac::enforcing([
            ("Reader", vec!["items/read"]),
            ("Writer", vec!["items/read", "items/write"]),
            ("Owner", vec![ANY_OPERATION]),
        ])
    }

    #[test]
    fn off_enforces_nothing() {
        let rbac = Rbac::off();
        assert!(!rbac.is_enforced());
        assert_eq!(rbac.evaluate(&[], "items/delete"), Decision::NotEnforced);
        assert!(rbac.evaluate(&[], "items/delete").permits());
    }

    #[test]
    fn roles_allow_their_operations_and_deny_the_rest() {
        let rbac = table();
        assert_eq!(
            rbac.evaluate(&roles(&["reader"]), "items/read"),
            Decision::Allowed
        );
        assert_eq!(
            rbac.evaluate(&roles(&["Reader"]), "items/write"),
            Decision::Denied
        );
        assert_eq!(
            rbac.evaluate(&roles(&["Reader", "WRITER"]), "items/write"),
            Decision::Allowed
        );
        assert_eq!(
            rbac.evaluate(&roles(&["Owner"]), "anything/at/all"),
            Decision::Allowed
        );
        assert_eq!(
            rbac.evaluate(&roles(&["Unknown"]), "items/read"),
            Decision::Denied
        );
        assert_eq!(rbac.evaluate(&[], "items/read"), Decision::Denied);
        assert!(!rbac.evaluate(&[], "items/read").permits());
        assert_eq!(
            rbac.evaluate(&roles(&["Writer"]), "Items/Read"),
            Decision::Denied,
            "operations are exact"
        );
    }
}
