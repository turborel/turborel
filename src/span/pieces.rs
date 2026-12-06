//! \[EXTENSION\] (RULES.md D3774) The pieces of a read of a table spanning
//! the ranges of its database. A scan reads the keys of an interval of
//! the keyspace (`span/keys.rs`): the table's, or those of a probe of a
//! prefix of its primary key. The node's own range reads the part it
//! holds. Every other part is cut into pieces by the map (`span/map.rs`),
//! each the keys one range is known to hold, and each piece is sent to
//! that range's branch as a fragment of the scan's plan, which the branch
//! runs at its snapshot. A part no range is known to hold is sent to the
//! range next to one known toward it, and a range that does not hold all
//! of a piece runs nothing and answers away, which the node learns, so
//! the read walks the ranges' chain as far as its keys reach.
//!
//! A piece's rows are read whole before the next message goes to its
//! branch, as a link carries one message's answer at a time, and the
//! pieces come back in the order of their keys.

use super::branches::{Spanned, lost};
use super::keys::Interval;
use super::link::Ranging;
use super::map::FORWARDS;
use super::queued::nowhere;
use super::wire::{Message, Scan};
use crate::error::Result;
use crate::storage::Row;

/// \[EXTENSION\] The rows of one piece: its least key, the order its
/// branch was opened in, and the rows.
pub struct Read {
    /// The piece's least key.
    pub low: Vec<u8>,
    /// Its branch's place in the order the transaction opened them.
    pub branch: usize,
    /// Its rows, in the order the fragment gives them.
    pub rows: Vec<Row>,
}

/// The parts of `keys` outside `own`: the one below it and the one above.
fn outside(keys: &Interval, own: &Interval) -> Vec<Interval> {
    let below =
        Interval { low: keys.low.clone(), high: Some(keys.high.clone().map_or_else(|| own.low.clone(), |h| h.min(own.low.clone()))) };
    let above = own.high.as_ref().map(|high| Interval { low: keys.low.clone().max(high.clone()), high: keys.high.clone() });
    [Some(below), above].into_iter().flatten().filter(|part| !part.is_empty()).collect()
}

impl Spanned {
    /// \[EXTENSION\] Reads `keys` of the table of span tag `tag` on every
    /// other range holding any, each running `fragment`, every change
    /// queued sent first, and gives each piece's rows in the order of
    /// their keys.
    ///
    /// # Errors
    ///
    /// The error a branch answers with. SQLCODE -919 if a link is lost.
    /// SQLSTATE 08T03 if no range is known toward a part, or the ranges
    /// sent it on more than `FORWARDS` times.
    pub(crate) fn scanned(&mut self, ranging: &Ranging, (tag, keys): (u64, &Interval), fragment: &[u8]) -> Result<Vec<Read>> {
        self.flush(ranging)?;
        let own = ranging.bounds().ok_or_else(nowhere)?;
        let mut todo = outside(keys, &own.keys);
        let (mut out, mut hops) = (Vec::new(), 0_usize);
        while let Some(want) = todo.pop() {
            hops = hops.saturating_add(1);
            if hops > FORWARDS.saturating_mul(2) {
                return Err(nowhere());
            }
            let first = ranging.map().pieces(&want).into_iter().next();
            let (range, piece) = match first {
                Some(p) if p.range.is_some_and(|r| r != own.range) => (p.range.unwrap_or_default(), p.keys),
                Some(p) => (ranging.toward(&p.keys), p.keys),
                None => continue,
            };
            if range == 0 || range == own.range {
                return Err(nowhere());
            }
            let types = self.types.clone();
            let branch = self.branch(range)?;
            branch.mark()?;
            let scan = Scan { tag, keys: piece.clone(), fragment: fragment.to_vec() };
            let answered = branch.ask(&Message::Scan(scan), &types)?;
            match answered.last {
                Message::Done(_) => {
                    out.push(Read { low: piece.low.clone(), branch: branch.index, rows: answered.rows });
                    if let Some(high) = piece.high.filter(|h| want.high.as_ref().is_none_or(|w| h < w)) {
                        todo.push(Interval { low: high, high: want.high });
                    }
                }
                Message::Away(below, above, held) => {
                    ranging.learn(range, held);
                    ranging.learn_next(range, (below, above));
                    todo.push(want);
                }
                other => return Err(lost(&format!("a branch answered a scan with {other:?}"))),
            }
        }
        out.sort_by(|a, b| a.low.cmp(&b.low));
        Ok(out)
    }
}
