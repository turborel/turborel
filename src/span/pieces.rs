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
//! Every range is sent its piece before any answer is read, so the ranges
//! read their pieces at the same time, as the sites of a parallel
//! database scan their partitions together [DeWitt and Gray, "Parallel
//! Database Systems: The Future of High Performance Database Systems",
//! CACM 35(6), 1992]. A link carries one message's answer at a time, so a
//! range holding two pieces is asked the second in the next round. The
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

/// A piece asked of a range in a round: the range and the piece's keys.
type Asked = (u64, Interval);

impl Spanned {
    /// \[EXTENSION\] Reads `keys` of the table of span tag `tag` on every
    /// other range holding any, each running `fragment`, its rows judged
    /// there by the runtime filters `told` holds, every change
    /// queued sent first, and gives each piece's rows in the order of
    /// their keys. Each round asks every range a piece at once, so the
    /// ranges read their pieces together, and asks again in the next what a
    /// range said it does not hold, the map then knowing more.
    ///
    /// # Errors
    ///
    /// The error a branch answers with. SQLCODE -919 if a link is lost.
    /// SQLSTATE 08T03 if no range is known toward a part, or some piece
    /// is still unread after twice `FORWARDS` rounds: a piece may be sent
    /// on as often as a forward is, and wait a round besides where a range
    /// is asked another piece first.
    pub(crate) fn scanned(
        &mut self,
        ranging: &Ranging,
        (tag, keys): (u64, &Interval),
        (fragment, told): (&[u8], &[u8]),
    ) -> Result<Vec<Read>> {
        let scan =
            |piece: &Interval| Message::Scan(Scan { tag, keys: piece.clone(), fragment: fragment.to_vec(), told: told.to_vec() }).encode();
        self.pieced(ranging, keys, &scan)
    }

    /// \[EXTENSION\] As `scanned`, each range sent the message `ask`
    /// makes of its piece, which it answers as a scan.
    ///
    /// # Errors
    ///
    /// As `scanned`.
    pub(crate) fn pieced(&mut self, ranging: &Ranging, keys: &Interval, ask: &dyn Fn(&Interval) -> Vec<u8>) -> Result<Vec<Read>> {
        self.flush(ranging)?;
        let own = ranging.bounds().ok_or_else(nowhere)?;
        let mut todo = outside(keys, &own.keys);
        let (mut out, mut rounds) = (Vec::new(), 0_usize);
        while !todo.is_empty() {
            rounds = rounds.saturating_add(1);
            if rounds > FORWARDS.saturating_mul(2) {
                return Err(nowhere());
            }
            let (asked, later) = Self::round(ranging, (own.range, todo))?;
            todo = later;
            let types = self.types.clone();
            // Each sent before any answer is read, and every answer read
            // before an error is given, so each link stays in step.
            let mut sent = Vec::new();
            let mut failed = None;
            for (range, piece) in asked {
                let scan = ask(&piece);
                let sending = self.branch(range).and_then(|branch| branch.mark().and_then(|()| branch.link.send(scan)));
                match sending {
                    Ok(()) => sent.push((range, piece)),
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                }
            }
            for (range, piece) in sent {
                let branch = self.branches.get(&range).ok_or_else(|| lost("a branch opened is gone"))?;
                match branch.answer(&types).map(|a| (a.last, a.rows)) {
                    Ok((Message::Done(_), rows)) => out.push(Read { low: piece.low.clone(), branch: branch.index, rows }),
                    Ok((Message::Away(below, above, held), _)) => {
                        ranging.learn(range, held);
                        ranging.learn_next(range, (below, above));
                        todo.push(piece);
                    }
                    Ok((other, _)) => {
                        failed.get_or_insert_with(|| lost(&format!("a branch answered a scan with {other:?}")));
                    }
                    Err(e) => {
                        failed.get_or_insert(e);
                    }
                }
            }
            if let Some(e) = failed {
                return Err(e);
            }
        }
        out.sort_by(|a, b| a.low.cmp(&b.low));
        Ok(out)
    }

    /// The pieces of `todo` asked in a round, one a range, each of a range
    /// the map says holds it or else of the one next to the node's own
    /// toward it, and those left for the next round.
    fn round(ranging: &Ranging, (own, todo): (u64, Vec<Interval>)) -> Result<(Vec<Asked>, Vec<Interval>)> {
        let map = ranging.map();
        let (mut asked, mut later): (Vec<Asked>, Vec<Interval>) = (Vec::new(), Vec::new());
        for want in todo {
            for piece in map.pieces(&want) {
                let range = match piece.range {
                    Some(range) if range != own => range,
                    Some(_) | None => ranging.toward(&piece.keys),
                };
                if range == 0 || range == own {
                    return Err(nowhere());
                }
                if asked.iter().any(|(r, _)| *r == range) {
                    later.push(piece.keys);
                } else {
                    asked.push((range, piece.keys));
                }
            }
        }
        Ok((asked, later))
    }
}
