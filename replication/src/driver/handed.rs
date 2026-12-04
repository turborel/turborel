//! \[EXTENSION\] What became of the hand-over a driver last asked of
//! its consensus (RULES.md D1490), kept until its waiter takes it.

use crate::HandOver;

/// \[EXTENSION\] What became of the hand-over last asked (RULES.md D1490).
#[derive(Debug, Default)]
pub(super) enum Handed {
    /// None waits, or its answer was taken.
    #[default]
    Idle,
    /// \[DESIGN\] It waits for its answer in this service (RULES.md D1618).
    Waiting,
    /// Its answer, until taken.
    Answered(HandOver),
}

impl Handed {
    /// Its answer, taken, if it has one.
    pub(super) fn take(&mut self) -> Option<HandOver> {
        match std::mem::take(self) {
            Handed::Answered(answer) => Some(answer),
            kept @ (Handed::Idle | Handed::Waiting) => {
                *self = kept;
                None
            }
        }
    }
}
