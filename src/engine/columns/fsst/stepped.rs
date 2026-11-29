//! \[DESIGN\] (RULES.md D1251) A LIKE pattern's machine
//! (`value/like/machine.rs`) stepped over texts coded by a table of
//! symbols, a code at a time, so a text is matched with no octet of it
//! decoded. Searching a text's codes for the codes of a piece would be
//! wrong, as the longest symbol is taken at each place, so one piece is
//! coded in as many ways as there are octets before it. The machine is
//! stepped instead. For each state and each symbol, the state after the
//! symbol's octets, each stepped in turn, is found once and kept in a
//! table, and a text is matched by one place of the table a code. A
//! piece that ends inside a symbol is found there, as the octets after
//! it in the symbol step the machine on from the piece's end, into the
//! states of the piece after it or into the state that accepts whatever
//! follows.
//!
//! A code of `ESCAPE` quotes the octet after it, which steps the machine
//! by itself. So a state's row has two halves of 256 places, which hold
//! the state after each code, the escape's leaving the state as it is,
//! and the state after each quoted octet. A text's codes are read one after
//! another, and all that is carried from one to the next, beside the
//! state, is whether it is quoted.
//!
//! In most of a text the machine stays in one state, the start of a
//! piece searched for, as few symbols end with a start of the piece. So
//! the codes are read in runs that leave the state as it is, a run's
//! loop asking only whether the place it reads holds the state it is in,
//! which waits for no place read before it. A step that changes the
//! state ends the run, and the next begins in the new state's row.
//!
//! \[DESIGN\] (RULES.md D1359) Of the start a run is skipped, as Pop,
//! Riedl and Neumann, "Compression-Aware LIKE" (DaMoN 2026), §4.5, skip
//! the codes a machine reads in its first state. The codes that leave
//! the start, and the quoted octets that do, are each a set of the 256
//! values of a byte, so a scan's kernels judge a vector of codes at once
//! (`Kernels::skip_codes`), the escapes among them too, and the machine
//! is stepped from the first code that changes its state. Of kernels
//! whose skip is the portable body the run is read as above.

use std::sync::Arc;

use super::{Coded, ESCAPE, Symbols};
use crate::kernels::Kernels;
use crate::kernels::portable::skip::{ByteSet, Stops};
use crate::value::like::machine::{Machine, OCTETS, START};

/// The places of a state's row, each code and then each quoted octet.
const ROW: usize = 2 * OCTETS;

/// \[DESIGN\] (RULES.md D1251) A pattern's machine as a table of
/// symbols steps it. It holds the state after each state and code, and
/// after each state and quoted octet.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::engine::columns) struct Steps {
    /// Each state's row.
    after: Vec<[u8; ROW]>,
    /// The state a text that matches ends in.
    accept: u8,
    /// The first of the states no octet leaves.
    settled: u8,
    /// The state after a code of no symbol, past the machine's own.
    malformed: u8,
    /// The codes and the quoted octets that leave the start (RULES.md
    /// D1359).
    start: Stops,
}

/// \[DESIGN\] (RULES.md D1359) The codes of `row`, the row of `state`,
/// and its quoted octets, that change the state. Of a row not there, it
/// is every one.
fn stops(row: Option<&[u8; ROW]>, state: u8) -> Stops {
    let leaves = |at: usize| row.and_then(|row| row.get(at)).is_none_or(|&next| next != state);
    let quoted = |octet: u8| usize::from(octet) | OCTETS;
    Stops { escape: ESCAPE, coded: ByteSet::of(|code| leaves(usize::from(code))), quoted: ByteSet::of(|octet| leaves(quoted(octet))) }
}

impl Symbols {
    /// The state after `state` of `machine` reads the octets of the
    /// symbol of `code`.
    fn stepped(&self, machine: &Machine, state: u8, code: usize) -> Option<u8> {
        let octets = self.words.get(code)?.get(..usize::from(*self.lens.get(code)?))?;
        Some(octets.iter().fold(state, |at, &octet| machine.step(at, octet)))
    }

    /// \[DESIGN\] (RULES.md D1251) `machine` as this table steps it. It is
    /// made once a pattern and a table, of two octets a state for each
    /// value of an octet, 130,560 octets at most (`MOST_STATES`).
    pub(in crate::engine::columns) fn steps(&self, machine: &Machine) -> Steps {
        // A machine has 255 states at most, so the value past them is an
        // octet's too.
        let malformed = u8::try_from(machine.states()).unwrap_or(u8::MAX);
        let mut after = vec![[malformed; ROW]; machine.states()];
        for (state, row) in (0..=u8::MAX).zip(after.iter_mut()) {
            let (codes, quoted) = row.split_at_mut(OCTETS);
            for (code, place) in codes.iter_mut().enumerate().take(self.count) {
                *place = self.stepped(machine, state, code).unwrap_or(malformed);
            }
            // The escape steps nothing, as the octet it quotes does.
            if let Some(place) = codes.get_mut(usize::from(ESCAPE)) {
                *place = state;
            }
            for (octet, place) in (0..=u8::MAX).zip(quoted.iter_mut()) {
                *place = machine.step(state, octet);
            }
        }
        let start = stops(after.get(usize::from(START)), START);
        Steps { after, accept: machine.accept(), settled: machine.first_settled(), malformed, start }
    }
}

impl Steps {
    /// [X3.135-1986 §5.14 GR5] Whether the text `codes` encode matches
    /// the pattern, read a code at a time, as `matches_on` with no
    /// skipper, which the tests compare a skip with.
    #[cfg(test)]
    pub(in crate::engine::columns) fn matches(&self, codes: &[u8]) -> Option<bool> {
        self.matches_on((codes, codes.len()), None)
    }

    /// [X3.135-1986 §5.14 GR5] Whether the text the first `len` of
    /// `codes` encode matches the pattern. None if a code is of no symbol,
    /// or they end in an escape, before the text is known to match or
    /// not. \[DESIGN\] (RULES.md D1359) Each run of the start is skipped
    /// by `skipper`'s kernels, if given, which read the codes after the
    /// text at times and judge none of them.
    pub(in crate::engine::columns) fn matches_on(&self, (codes, len): (&[u8], usize), skipper: Option<&dyn Kernels>) -> Option<bool> {
        let text = codes.get(..len)?;
        let (mut state, mut quoted) = (START, false);
        let mut rest = text.iter();
        'text: while state < self.settled {
            if let Some(kernels) = skipper.filter(|_| state == START) {
                // A step that changes the state reads no escape, so the
                // start is entered with no code quoted.
                let done = len.saturating_sub(rest.len());
                let (passed, at) = kernels.skip_codes(codes.get(done..)?, rest.len(), &self.start);
                rest = text.get(done.saturating_add(passed)..)?.iter();
                quoted = at;
            }
            let row = self.after.get(usize::from(state))?;
            // A run of codes that leave the state as it is.
            loop {
                let Some(&octet) = rest.next() else { break 'text };
                let half = if quoted { OCTETS } else { 0 };
                let next = row.get(half | usize::from(octet)).copied()?;
                quoted = !quoted && octet == ESCAPE;
                if next != state {
                    state = next;
                    break;
                }
            }
        }
        // Read to their end, they may not end in an escape.
        if state == self.malformed || (state < self.settled && quoted) {
            return None;
        }
        Some(state == self.accept)
    }
}

/// \[DESIGN\] (RULES.md D1251, D1342) The tables of steps of a scan's
/// LIKEs, each kept with the table of symbols it was made of. A group's
/// chunks of a column are coded by one table, so a LIKE's steps are made
/// once a group and found again by its chunks' table being the same. The
/// group's own table is held here, so it is told by where it lies and no
/// other can take its place while the steps are kept. Of chunks that each
/// hold a table, the same is one equal to the last read, symbol for
/// symbol.
#[derive(Debug, Default)]
pub(in crate::engine::columns) struct Stepped {
    /// Of each LIKE, by its conjunct's place in the scan's condition,
    /// the table of symbols last read and its steps.
    held: Vec<(usize, Of, Steps)>,
    /// How many tables of steps were made, as a test counts them.
    #[cfg(test)]
    pub(in crate::engine::columns) made: usize,
}

/// The table of symbols steps were made of, a group's or a copy of one a
/// chunk holds in itself.
#[derive(Debug)]
enum Of {
    Group(Arc<Symbols>),
    Own(Box<Symbols>),
}

impl Of {
    /// Whether it is the table `texts` are coded by. Of a group's, it must
    /// be the very one. Of a chunk's own, it must have the same symbols.
    fn is(&self, texts: &Coded<'_>) -> bool {
        match (self, texts.shared()) {
            (Of::Group(held), Some(shared)) => Arc::ptr_eq(held, shared),
            (Of::Own(held), None) => **held == *texts.symbols(),
            (Of::Group(_), None) | (Of::Own(_), Some(_)) => false,
        }
    }

    /// The table `texts` are coded by, to be held.
    fn held(texts: &Coded<'_>) -> Of {
        texts.shared().map_or_else(|| Of::Own(Box::new(*texts.symbols())), |shared| Of::Group(Arc::clone(shared)))
    }
}

impl Stepped {
    /// The steps of `machine`, the LIKE at place `at` of a scan's
    /// condition, by the table `texts` are coded by. They are those held,
    /// if made of the same table, else made and held in their place.
    pub(in crate::engine::columns) fn of(&mut self, at: usize, texts: &Coded<'_>, machine: &Machine) -> Option<&Steps> {
        let found = self.held.iter().position(|(place, ..)| *place == at);
        let same = found.and_then(|n| self.held.get(n)).is_some_and(|(_, of, _)| of.is(texts));
        if !same {
            #[cfg(test)]
            {
                self.made = self.made.saturating_add(1);
            }
            let made = (at, Of::held(texts), texts.symbols().steps(machine));
            match found.and_then(|n| self.held.get_mut(n)) {
                Some(slot) => *slot = made,
                None => self.held.push(made),
            }
        }
        let n = found.unwrap_or(self.held.len().saturating_sub(1));
        self.held.get(n).map(|(_, _, steps)| steps)
    }
}

// Unit tests of the steps against the pattern's own matching of the text
// decoded (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
