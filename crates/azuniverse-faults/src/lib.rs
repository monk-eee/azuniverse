//! Bounded, deterministic fault selection for opted-in local tests.
//!
//! Adapted from Azuifer's `src/faults.rs` at 1cfb1c0368d561f20471798c17501e96d94a3efc.
//! Hosts own opt-in, loopback restrictions, request exclusions, request-body limits, and
//! applying decisions. This crate neither sleeps nor touches a connection.

mod rule;

use std::{
    error::Error,
    fmt,
    sync::{Mutex, MutexGuard, PoisonError},
};

use serde::{Deserialize, Serialize};

pub use rule::{
    Action, FaultSpec, MAX_DELAY_MS, MAX_RETRY_AFTER_SECS, Outcome, RuleError, RuleSpec,
};

/// Maximum number of simultaneously active rules.
pub const MAX_RULES: usize = 64;

/// An action selected by a rule. The host applies the delay before the outcome.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatchedAction {
    pub rule_id: u64,
    pub action: Action,
}

/// A rule's ID and current configuration, including its remaining hits.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedRule {
    pub id: u64,
    pub rule: RuleSpec,
}

/// A checkpoint of FIFO rules, the ID counter, and the random stream position.
///
/// Bound the encoded input size before deserializing untrusted snapshots.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedRules {
    pub next_id: u64,
    pub rng_state: u64,
    pub rules: Vec<SavedRule>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FaultsError {
    InvalidRule(RuleError),
    CapacityExceeded,
    InvalidSavedRuleId,
    RuleIdExhausted,
    /// No longer returned: the rules stay usable after a panic.
    Poisoned,
}

impl fmt::Display for FaultsError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRule(error) => fmt::Display::fmt(error, out),
            Self::CapacityExceeded => write!(out, "at most {MAX_RULES} active rules are allowed"),
            Self::InvalidSavedRuleId => out.write_str("saved rule IDs must increase up to next_id"),
            Self::RuleIdExhausted => out.write_str("fault rule IDs exhausted"),
            Self::Poisoned => out.write_str("fault rule lock poisoned"),
        }
    }
}

impl Error for FaultsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidRule(error) => Some(error),
            _ => None,
        }
    }
}

impl From<RuleError> for FaultsError {
    fn from(error: RuleError) -> Self {
        Self::InvalidRule(error)
    }
}

/// Shared FIFO engine. Starting without rules is inert.
pub struct Faults {
    state: Mutex<SavedRules>,
}

impl Faults {
    /// Starts an empty engine with the host's seed (e.g. `--fault-seed`).
    pub fn new(seed: u64) -> Self {
        Self {
            state: Mutex::new(SavedRules {
                next_id: 0,
                rng_state: seed,
                rules: Vec::new(),
            }),
        }
    }

    pub fn add(&self, mut rule: RuleSpec) -> Result<u64, FaultsError> {
        rule.normalize()?;
        let mut state = self.lock();
        if state.rules.len() == MAX_RULES {
            return Err(FaultsError::CapacityExceeded);
        }
        let id = state
            .next_id
            .checked_add(1)
            .ok_or(FaultsError::RuleIdExhausted)?;
        state.rules.push(SavedRule { id, rule });
        state.next_id = id;
        Ok(id)
    }

    /// Returns whether a rule with the given ID was present.
    pub fn remove(&self, id: u64) -> Result<bool, FaultsError> {
        let mut state = self.lock();
        let previous = state.rules.len();
        state.rules.retain(|rule| rule.id != id);
        Ok(previous != state.rules.len())
    }

    /// Removes active rules without reusing IDs or rewinding the random stream.
    pub fn clear(&self) -> Result<(), FaultsError> {
        self.lock().rules.clear();
        Ok(())
    }

    pub fn snapshot(&self) -> Result<SavedRules, FaultsError> {
        Ok(self.lock().clone())
    }

    /// Validates the whole checkpoint before atomically replacing live state.
    pub fn restore(&self, saved: SavedRules) -> Result<(), FaultsError> {
        let SavedRules {
            next_id,
            rng_state,
            rules,
        } = saved;
        if rules.len() > MAX_RULES {
            return Err(FaultsError::CapacityExceeded);
        }
        let mut restored = Vec::with_capacity(rules.len());
        let mut previous = 0;
        for mut saved_rule in rules {
            if saved_rule.id <= previous || saved_rule.id > next_id {
                return Err(FaultsError::InvalidSavedRuleId);
            }
            saved_rule.rule.normalize()?;
            previous = saved_rule.id;
            restored.push(saved_rule);
        }
        *self.lock() = SavedRules {
            next_id,
            rng_state,
            rules: restored,
        };
        Ok(())
    }

    /// Selects the first scope and probability match in FIFO order.
    ///
    /// A probability miss falls through without consuming a hit. Out-of-scope
    /// rules and 0%/100% rules do not consume random draws. Reproducibility
    /// requires the same evaluation order, including for concurrent callers.
    pub fn take_match(
        &self,
        service: &str,
        method: &str,
        path: &str,
    ) -> Result<Option<MatchedAction>, FaultsError> {
        let mut state = self.lock();
        let SavedRules {
            rng_state, rules, ..
        } = &mut *state;
        for (index, saved) in rules.iter_mut().enumerate() {
            if !saved.rule.matches(service, method, path)
                || !passes(rng_state, saved.rule.percent.unwrap_or(100))
            {
                continue;
            }
            let matched = MatchedAction {
                rule_id: saved.id,
                action: saved.rule.action(),
            };
            if let Some(remaining) = &mut saved.rule.remaining {
                *remaining -= 1;
                if *remaining == 0 {
                    rules.remove(index);
                }
            }
            return Ok(Some(matched));
        }
        Ok(None)
    }

    /// A panic under this lock leaves every rule whole, so later calls carry on: a rule is
    /// checked before the lock is taken, and added, replaced or removed in one step.
    fn lock(&self) -> MutexGuard<'_, SavedRules> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn passes(state: &mut u64, percent: u8) -> bool {
    match percent {
        0 => false,
        100 => true,
        _ => loop {
            // SplitMix64's fixed wrapping arithmetic provides a portable stream.
            *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut draw = *state;
            draw = (draw ^ (draw >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            draw = (draw ^ (draw >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            draw ^= draw >> 31;
            // Exclude the incomplete bucket for an unbiased integer percentage.
            if draw < u64::MAX - u64::MAX % 100 {
                break draw % 100 < u64::from(percent);
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    #[test]
    fn rules_keep_working_after_a_panic_under_the_lock() -> Result<(), FaultsError> {
        let faults = Faults::new(7);
        let rule = RuleSpec {
            status: Some(503),
            remaining: Some(2),
            ..RuleSpec::default()
        };
        assert_eq!(faults.add(rule.clone())?, 1);
        let before = faults.snapshot()?;
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _state = faults.state.lock();
            resume_unwind(Box::new("expected"));
        }));
        assert!(panicked.is_err() && faults.state.is_poisoned());

        assert_eq!(faults.snapshot()?, before);
        for _ in 0..2 {
            assert!(faults.take_match("any", "GET", "/")?.is_some());
        }
        assert_eq!(faults.take_match("any", "GET", "/")?, None);
        assert_eq!(faults.add(rule)?, 2);
        assert!(faults.remove(2)?);
        faults.restore(before)?;
        faults.clear()
    }
}
