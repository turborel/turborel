//! \[DESIGN\] (RULES.md D1253) A LIKE judged of a chunk kept as a
//! dictionary once an entry, its rows then by their codes. A dictionary
//! keeps its entries' octets one after another, as they were written,
//! so they are one arena whose values end where the entries do, and the
//! pattern's longest piece is searched for in all of it at once by the
//! database's kernels (`value/like/arena.rs`, D1119), which compare a
//! vector of places at a time. An entry the search never stops in does
//! not match, and one it stops in is matched whole by its pieces.
//!
//! Each entry is matched once, where a row at a time matches the entry
//! of each row asked for. Both search the same octets by the same
//! pieces, so the entries cost no more than the rows once the rows asked
//! of the chunk are no fewer than its entries, and that is when the
//! entries are judged. Of fewer rows, as an earlier conjunct leaves of a
//! dictionary of many entries, each row's entry is matched alone
//! (`coded.rs`), and the entries no row asks for are never read.
//!
//! \[DESIGN\] (RULES.md D1356) A chunk holds a few hundred rows, so a
//! search of its entries alone spends much of itself starting and
//! ending, as a value searched alone does (D1119). The entries of the
//! dictionary chunks of a run are gathered into one arena instead, each
//! row asked kept with its entry's place in it, and the arena is searched
//! once, before a chunk of another kind is judged, so the rows stay in
//! order, and once enough rows are gathered to tell whether the run is
//! given whole (`coded.rs`).

use super::super::encoded::Body;
use super::super::packed::get;
use super::super::{Chunk, WORD, read_word};
use crate::kernels::Kernels;
use crate::storage::Liked;
use crate::storage::mask::index;

/// \[DESIGN\] (RULES.md D1356) The entries of a run's dictionary chunks
/// gathered into one arena, to be searched at once, and the rows asked
/// of them, each with its entry's place in the arena.
#[derive(Debug, Default)]
pub(super) struct Gathered {
    /// The entries' octets, one after another.
    arena: Vec<u8>,
    /// Where each entry ends in the arena.
    ends: Vec<usize>,
    /// Each row asked that is not null, by its place from the run's
    /// first, with its entry's number among those gathered.
    rows: Vec<(u32, usize)>,
    /// The rows asked of the chunks gathered, nulls among them.
    asked: usize,
}

impl Gathered {
    /// Gathers the entries of `chunk`, a dictionary whose first row is
    /// `first`, and its rows of `these`, places from `from`, if the rows
    /// asked are enough (`ROWS_FOR_ENTRIES`). False,
    /// nothing gathered, if they are fewer, which are matched a row at a
    /// time, if the chunk is not a dictionary, or if its entries do not
    /// lie one after another within its octets or a code is of no entry.
    pub(super) fn take(&mut self, chunk: &Chunk<'_>, (first, from): (u32, u32), these: &[u32]) -> bool {
        let Some((arena, ends)) = entries_of(chunk, these.len()) else { return false };
        let (base, held) = (self.ends.len(), self.arena.len());
        let mut rows = Vec::with_capacity(these.len());
        for &r in these {
            let n = index(from.saturating_add(r).saturating_sub(first));
            if chunk.is_null(n) {
                continue;
            }
            let Some(code) = chunk.code(n).filter(|&code| code < ends.len()) else { return false };
            rows.push((r, base.saturating_add(code)));
        }
        self.arena.extend_from_slice(arena);
        self.ends.extend(ends.iter().map(|end| held.saturating_add(*end)));
        self.rows.extend(rows);
        self.asked = self.asked.saturating_add(these.len());
        true
    }

    /// The rows asked of the chunks gathered and not yet judged.
    pub(super) fn asked(&self) -> usize {
        self.asked
    }

    /// Pushes to `out` the rows gathered whose entry `like` keeps, the
    /// arena searched at once by `kernels`, in the order they were
    /// gathered, and empties what is gathered.
    pub(super) fn judge(&mut self, (like, kernels): (&Liked, &dyn Kernels), out: &mut Vec<u32>) {
        if !self.rows.is_empty() {
            let kept = like.keeps_each((&self.arena, &self.ends), kernels);
            out.extend(self.rows.iter().filter(|(_, e)| kept.get(*e).copied().unwrap_or(false)).map(|(r, _)| *r));
        }
        self.arena.clear();
        self.ends.clear();
        self.rows.clear();
        self.asked = 0;
    }
}

/// \[DESIGN\] (RULES.md D1356) The entries of a dictionary chunk are
/// gathered where the rows asked of it, this many times over, are no
/// fewer than its entries.
pub(super) const ROWS_FOR_ENTRIES: usize = 1;

/// The octets of the entries of `chunk`, if a dictionary, one after
/// another, and where each ends among them, if `asked` rows are enough
/// (`ROWS_FOR_ENTRIES`) and they lie one after another within its
/// octets.
fn entries_of<'c>(chunk: &'c Chunk<'_>, asked: usize) -> Option<(&'c [u8], Vec<usize>)> {
    let Body::Dictionary { offsets, entries, .. } = &chunk.body else { return None };
    let count = offsets.len().checked_div(WORD)?.checked_sub(1)?;
    if asked.saturating_mul(ROWS_FOR_ENTRIES) < count {
        return None;
    }
    let start = read_word(offsets, 0).ok()?;
    let ends = (1..=count).map(|e| read_word(offsets, e.checked_mul(WORD)?).ok()?.checked_sub(start)).collect::<Option<Vec<usize>>>()?;
    // Entries one after another, each within the octets held.
    if !ends.is_sorted() {
        return None;
    }
    Some((entries.get(start..start.checked_add(ends.last().copied().unwrap_or(0))?)?, ends))
}

impl Chunk<'_> {
    /// The code of row `n` of a dictionary chunk.
    fn code(&self, n: usize) -> Option<usize> {
        let Body::Dictionary { bits, codes, .. } = &self.body else { return None };
        usize::try_from(get(codes, *bits, n)?).ok()
    }
}

// Unit tests: a dictionary's entries judged once against each row's
// entry matched alone (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
