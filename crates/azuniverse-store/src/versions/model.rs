//! A pure reference model of conditional writes: one map of keys to values
//! and versions, and a count of issued versions. Tests compare each backend
//! with it.

use std::collections::BTreeMap;
use std::num::NonZeroU64;

use super::{Precondition, PreconditionFailed, Refused, Version};

/// One operation on an entry table whose rows carry versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    Get(&'static str),
    Put(&'static str, u8, Precondition),
    /// A write whose closure changes the row and then refuses.
    Rejected(&'static str, Precondition),
    Delete(&'static str, Precondition),
    List,
}

/// What an operation returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Outcome {
    Got(Option<(u8, Version)>),
    Put(Result<Version, PreconditionFailed>),
    Rejected(Refused<()>),
    Deleted(Result<bool, PreconditionFailed>),
    Listed(Vec<(String, u8, Version)>),
    /// The backend returned something the model never does.
    Broken(String),
}

#[derive(Debug, Clone, Default)]
pub(super) struct Model {
    entries: BTreeMap<&'static str, (u8, Version)>,
    issued: u64,
}

/// The `sequence`th version a store issues, counting from 1.
pub(super) fn version(sequence: u64) -> Option<Version> {
    NonZeroU64::new(sequence).map(Version::from_sequence)
}

impl Model {
    pub(super) const fn issued(&self) -> u64 {
        self.issued
    }

    pub(super) fn apply(&mut self, op: &Op) -> Outcome {
        match *op {
            Op::Get(key) => Outcome::Got(self.entries.get(key).copied()),
            Op::Put(key, value, precondition) => match precondition.check(self.current(key)) {
                Err(failed) => Outcome::Put(Err(failed)),
                Ok(()) => match version(self.issued + 1) {
                    Some(next) => {
                        self.issued += 1;
                        self.entries.insert(key, (value, next));
                        Outcome::Put(Ok(next))
                    }
                    None => Outcome::Broken("the model ran out of versions".into()),
                },
            },
            Op::Rejected(key, precondition) => {
                Outcome::Rejected(match precondition.check(self.current(key)) {
                    Err(failed) => Refused::PreconditionFailed(failed),
                    Ok(()) => Refused::Op(()),
                })
            }
            Op::Delete(key, precondition) => Outcome::Deleted(
                precondition
                    .check(self.current(key))
                    .map(|()| self.entries.remove(key).is_some()),
            ),
            Op::List => Outcome::Listed(
                self.entries
                    .iter()
                    .map(|(key, &(value, version))| ((*key).to_owned(), value, version))
                    .collect(),
            ),
        }
    }

    fn current(&self, key: &str) -> Option<Version> {
        self.entries.get(key).map(|&(_, version)| version)
    }
}
