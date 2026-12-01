//! [ISO/IEC 9075-2:2023 §15.21 GR6m] The triggered action exception of
//! triggered actions nested in one another, told once (RULES.md D1585).
//! Each action that fails raises SQLSTATE 09000 for the condition that
//! failed it, so an action nested in others fails each of them in turn.
//! The exception of the outermost names every trigger of the chain, the
//! innermost first and a run of one trigger by its count, and the
//! condition that failed the innermost, its rule cited once.

use super::{SqlError, SqlState};

/// [ISO/IEC 9075-2:2023 §15.21 GR6m] Of a triggered action exception, the
/// triggers whose triggered actions failed, each nested in the next, and
/// the condition that failed the first.
#[derive(Debug, Clone)]
pub struct Triggered {
    /// The triggers, the innermost first.
    pub triggers: Vec<String>,
    /// The condition the innermost triggered action failed with.
    pub cause: SqlError,
}

impl SqlError {
    /// [ISO/IEC 9075-2:2023 §15.21 GR6m, §23.1 GR4g] The triggered action
    /// exception of trigger `trigger`, raised for `cause`. It is SQLSTATE
    /// 09000 with the SQLCODE of the condition that failed the innermost
    /// action. A `cause` that is itself the exception of an action nested
    /// in this one is not told again, its triggers joined to this one's.
    #[must_use]
    pub fn triggered(trigger: String, mut cause: SqlError) -> SqlError {
        let mut chain = match cause.triggered.take() {
            Some(inner) => *inner,
            None => Triggered { triggers: Vec::new(), cause },
        };
        chain.triggers.push(trigger);
        let msg = format!(
            "[ISO/IEC 9075-2:2023 §15.21 GR6m] {}: SQLSTATE {}: {}",
            failed(&chain.triggers),
            chain.cause.sqlstate().as_str(),
            chain.cause.described()
        );
        let mut e = SqlError::new(chain.cause.code, msg).with_state(SqlState::TRIGGERED_ACTION_EXCEPTION);
        e.triggered = Some(Box::new(chain));
        e
    }
}

/// What failed, of the triggers `triggers`, the innermost first. The
/// innermost is named, then the triggers it was nested in, a trigger
/// nested in itself again and again once with its count.
fn failed(triggers: &[String]) -> String {
    let Some((first, outer)) = triggers.split_first() else {
        return "a triggered action failed".to_owned();
    };
    let mut runs: Vec<(&str, usize)> = Vec::new();
    for t in outer {
        let again = runs.last_mut().filter(|(name, _)| *name == t.as_str());
        match again {
            Some((_, count)) => *count = count.saturating_add(1),
            None => runs.push((t, 1)),
        }
    }
    let told: Vec<String> =
        runs.iter().map(|(name, count)| if *count == 1 { (*name).to_owned() } else { format!("{name} {count} times") }).collect();
    if told.is_empty() {
        format!("the triggered action of trigger {first} failed")
    } else {
        format!("the triggered action of trigger {first} failed, nested in those of {}", told.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    fn root() -> SqlError {
        SqlError::new(Code::Data, "[X3.135-1986 §5.9 GR5] a divisor shall not be 0").with_state(SqlState::DIVISION_BY_ZERO)
    }

    /// Verifies: [ISO/IEC 9075-2:2023 §15.21 GR6m] RULES.md D1585. One
    /// failed action is told with its trigger and its cause, the cause's
    /// rule and SQLCODE kept, as SQLSTATE 09000.
    #[test]
    fn one_failed_action_names_its_trigger_and_cause() {
        let e = SqlError::triggered("S.T".to_owned(), root());
        assert_eq!(e.msg, "the triggered action of trigger S.T failed: SQLSTATE 22012: a divisor shall not be 0 [X3.135-1986 §5.9 GR5]");
        assert_eq!((e.code, e.sqlstate()), (Code::Data, SqlState::TRIGGERED_ACTION_EXCEPTION));
        assert_eq!(e.rule.as_deref(), Some("ISO/IEC 9075-2:2023 §15.21 GR6m"));
    }

    /// Verifies: [ISO/IEC 9075-2:2023 §15.21 GR6m] RULES.md D1585. Actions
    /// nested in one another are told once, the innermost first, a run of
    /// one trigger by its count, and each rule cited once.
    #[test]
    fn nested_actions_are_told_once() {
        let mut e = SqlError::triggered("S.A".to_owned(), root());
        for _ in 0..3_u32 {
            e = SqlError::triggered("S.B".to_owned(), e);
        }
        e = SqlError::triggered("S.C".to_owned(), e);
        assert_eq!(
            e.msg,
            "the triggered action of trigger S.A failed, nested in those of S.B 3 times, S.C: SQLSTATE 22012: a divisor shall not be 0 [X3.135-1986 §5.9 GR5]"
        );
        assert_eq!(e.described().matches("GR6m").count(), 1);
        assert_eq!(e.msg.matches("failed").count(), 1);
    }

    /// Verifies: [ISO/IEC 9075-2:2023 §15.21 GR6m] RULES.md D1585. A
    /// condition 09000 that is no action's exception, as one signalled, is
    /// a cause like another.
    #[test]
    fn a_signalled_09000_is_a_cause() {
        let signalled = SqlError::new(Code::Signalled, "condition signalled").with_state(SqlState::TRIGGERED_ACTION_EXCEPTION);
        let e = SqlError::triggered("S.T".to_owned(), signalled);
        assert_eq!(e.msg, "the triggered action of trigger S.T failed: SQLSTATE 09000: condition signalled");
    }
}
