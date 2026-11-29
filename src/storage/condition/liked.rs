//! \[DESIGN\] (RULES.md D1251) A LIKE as a scan is told it. It holds the
//! constant pattern made ready to match a text's octets, and whether NOT was
//! written. It also holds the pattern's machine over octets
//! (`value/like/machine.rs`), made once for the statement. A scan steps the
//! machine over texts it holds coded, none decoded.

use crate::kernels::Kernels;
use crate::value::like::Searched;
use crate::value::like::machine::Machine;
use crate::value::{BytesLike, LikePattern};

/// [X3.135-1986 §5.14] (RULES.md D1251) `LIKE pattern`, or NOT LIKE,
/// of a constant pattern of no `_`, as a scan is told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Liked {
    /// The pattern, matched of a text's octets by its pieces.
    pattern: BytesLike,
    /// NOT LIKE was written.
    not: bool,
    /// The pattern's machine.
    machine: Machine,
}

impl Liked {
    /// `LIKE pattern`, or NOT LIKE if `not`. None of a pattern that has no
    /// machine, which is one with `_` or of pieces too long
    /// (`LikePattern::machine`). A scan is not told such a pattern.
    pub fn of(pattern: &LikePattern, not: bool) -> Option<Liked> {
        Some(Liked { pattern: pattern.bytes()?, not, machine: pattern.machine()? })
    }

    /// [X3.135-1986 §5.14 GR5; §5.18] Whether the predicate is true of
    /// the character string of the octets `text`, which matches the
    /// pattern or, of NOT LIKE, does not.
    pub fn keeps(&self, text: &[u8]) -> bool {
        self.pattern.matches(text) != self.not
    }

    /// \[DESIGN\] (RULES.md D1358) As `keeps`, with the pattern's pieces
    /// searched for by `searched`.
    pub(crate) fn keeps_by(&self, text: &[u8], searched: &Searched<'_>) -> bool {
        self.pattern.matches_by(text, searched) != self.not
    }

    /// \[DESIGN\] (RULES.md D1253) As `keeps`, of each value of an arena.
    /// `values` holds the arena's octets, and the `n`th value ends at the
    /// `n`th end. Where the pattern has a piece between two `%`s, `kernels`
    /// search the arena at once (`BytesLike::matches_each`).
    pub fn keeps_each(&self, values: (&[u8], &[usize]), kernels: &dyn Kernels) -> Vec<bool> {
        let mut each = self.pattern.matches_each(values, kernels);
        for kept in &mut each {
            *kept = *kept != self.not;
        }
        each
    }

    /// Whether NOT LIKE was written.
    pub fn not(&self) -> bool {
        self.not
    }

    /// The pattern's machine over octets.
    pub(crate) fn machine(&self) -> &Machine {
        &self.machine
    }
}
