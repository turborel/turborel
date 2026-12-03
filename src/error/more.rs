//! \[DESIGN\] What an error tells beyond its kind, SQLSTATE, message and
//! position, where it tells more. These are the rule it breaks, what it is
//! about and the triggered actions it failed. They are kept behind one box
//! (`More`), so an error, and every `Result` that may hold one, is at
//! most 56 octets, and a const assertion holds it there (RULES.md D1585).

use super::{SqlError, Subject, Triggered};

/// \[DESIGN\] What an error tells beyond its kind, SQLSTATE, message and
/// position (`SqlError::more`).
#[derive(Debug, Clone, Default)]
pub struct More {
    /// The rule of a standard broken, as the standard prints it, if one is,
    /// such as `X3.135-1986 §8.3 SR6` or `ISO/IEC 9075:1992 §11.8 GR7`.
    rule: Option<String>,
    /// \[EXTENSION\] What it is about, where known. These are the
    /// constraint, table, column or cursor GET DIAGNOSTICS gives [ISO/IEC
    /// 9075:1992 §18.1].
    subject: Option<Subject>,
    /// [ISO/IEC 9075-2:2023 §15.21 GR6m] Of a triggered action exception,
    /// the triggers whose actions failed and the condition that failed the
    /// innermost, so an action that nests it tells them once (RULES.md
    /// D1585).
    chain: Option<Triggered>,
}

/// \[DESIGN\] The most octets an error takes. On a target of 64-bit words
/// its kind and SQLSTATE take one word, its message three, its position
/// two and the box of `More` one. So each `Result` that may hold one stays
/// small, and so do the frames of each recursion that holds such results
/// (RULES.md D1585, D106).
const MOST_OCTETS: usize = 56;
const _: () = assert!(size_of::<SqlError>() <= MOST_OCTETS, "an error is at most 56 octets (RULES.md D1585)");

impl SqlError {
    /// What it tells beyond its kind, SQLSTATE, message and position, made
    /// if it told nothing more.
    fn more_mut(&mut self) -> &mut More {
        self.more.get_or_insert_with(Box::default)
    }

    /// The rule of a standard it breaks, if it breaks one, such as
    /// `X3.135-1986 §8.3 SR6` (RULES.md R-ERR-2).
    pub fn rule(&self) -> Option<&str> {
        self.more.as_deref()?.rule.as_deref()
    }

    /// Says it breaks the rule `rule`, or none.
    pub fn set_rule(&mut self, rule: Option<String>) {
        if rule.is_some() || self.more.is_some() {
            self.more_mut().rule = rule;
        }
    }

    /// \[EXTENSION\] What it is about, where known [ISO/IEC 9075:1992
    /// §18.1].
    pub fn subject(&self) -> Option<&Subject> {
        self.more.as_deref()?.subject.as_ref()
    }

    /// \[EXTENSION\] What it is about, to change, where known.
    pub fn subject_mut(&mut self) -> Option<&mut Subject> {
        self.more.as_deref_mut()?.subject.as_mut()
    }

    /// \[EXTENSION\] What it is about, to change, about nothing yet if it
    /// was about nothing.
    pub fn subject_or_default(&mut self) -> &mut Subject {
        self.more_mut().subject.get_or_insert_with(Subject::default)
    }

    /// \[EXTENSION\] What it was about, taken from it.
    pub(super) fn take_subject(&mut self) -> Option<Subject> {
        self.more.as_deref_mut()?.subject.take()
    }

    /// [ISO/IEC 9075-2:2023 §15.21 GR6m] Of a triggered action exception,
    /// the triggers whose actions failed and the condition that failed the
    /// innermost (RULES.md D1585).
    pub fn chain(&self) -> Option<&Triggered> {
        self.more.as_deref()?.chain.as_ref()
    }

    /// The chain of triggers of a triggered action exception, taken from
    /// it.
    pub(super) fn take_chain(&mut self) -> Option<Triggered> {
        self.more.as_deref_mut()?.chain.take()
    }

    /// Says it is the triggered action exception of `chain`.
    pub(super) fn set_chain(&mut self, chain: Triggered) {
        self.more_mut().chain = Some(chain);
    }
}
