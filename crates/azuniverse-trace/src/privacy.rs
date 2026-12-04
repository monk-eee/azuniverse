//! Adapted from Azuifer's `azuifer-core/src/privacy.rs` at `50c873c`.

pub use data_privacy::{Classified, RedactedToString};
use data_privacy::{
    DataClass, Sensitive,
    simple_redactor::{SimpleRedactor, SimpleRedactorMode},
};
use std::{borrow::Cow, fmt};

pub const MASK: &str = "REDACTED";
const CLASS: DataClass = DataClass::new("azuniverse", "credential");
const REDACTOR: SimpleRedactor =
    SimpleRedactor::with_mode(SimpleRedactorMode::Insert(Cow::Borrowed(MASK)));

#[derive(Clone, Eq, PartialEq)]
pub struct Credential<T>(Sensitive<T>);

impl<T> Credential<T> {
    pub fn new(value: T) -> Self {
        Self(Sensitive::new(value, CLASS))
    }

    pub fn expose(&self) -> &T {
        self.0.declassify_ref()
    }
}

impl<T: fmt::Display> Credential<T> {
    pub fn redacted(&self) -> String {
        self.0.to_redacted_string(&REDACTOR)
    }
}

impl<T> Classified for Credential<T> {
    fn data_class(&self) -> &DataClass {
        self.0.data_class()
    }
}

impl<T> fmt::Display for Credential<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(MASK)
    }
}

impl<T> fmt::Debug for Credential<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("Credential").field(&MASK).finish()
    }
}
