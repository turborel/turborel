//! \[DESIGN\] (RULES.md D1584) The changes of an index's structure, logged.
//! A graph index of the HNSW or DiskANN method changes its structure as
//! each row is inserted, and the links it makes follow the order its
//! writers ran in, so copies inserting apart would hold apart graphs. So
//! the copy of the database taking changes logs each change its indexes
//! make as deltas, and every other copy applies them and makes none of its
//! own. An index's deltas go to the log as records outside any transaction
//! (`Change::Linked`), appended unsynced as they are made. The commit that
//! follows syncs them with its own, so a row's entry is never durable after
//! its row. A run of an index's whole, and what maintenance changes, has
//! no commit after it, so it is synced as it is logged (`sync_linked`). A rollback takes the entry back, as a change logged too.
//!
//! An index is linked to the log once it is built, its first run the whole
//! graph, after its definition. It is linked again whenever the log is
//! set. After a recovery each is linked so again, as the entries recovery
//! mended were made before the log was set. A copy following applies each
//! record in log order, as recovery and a restore replay it, and an index
//! passes over the deltas its pages already hold.

use std::sync::Arc;

use super::indexes::IndexSpec;
use super::{Database, State};
use crate::catalog::IndexDesc;
use crate::diagnostics::Event;
use crate::engine::linked::{Applied, Bytes, LinkSink};
use crate::error::Result;
use crate::index::{Index, LoadKind};
use crate::log::record::{Change, Record};
use crate::log::{Log, Lsn};
use crate::txn::{HELD_BYTES, NO_TRANSACTION, Timestamp, Transactions};

mod renewed;
mod wholes;
#[cfg(feature = "test-hooks")]
pub use wholes::{cut_next_run, lose_next_run, scramble_before_replay};

/// Where an index's deltas go: its database's log.
struct Sink {
    /// The log.
    log: Arc<dyn Log>,
    /// The database's transactions, stopped if a record cannot be appended.
    tx: Arc<Transactions>,
    /// The index's name.
    index: String,
}

impl LinkSink for Sink {
    /// Appends `deltas` as records of at most HELD_BYTES of deltas each,
    /// beyond a single delta that is longer, so a run of a whole graph is
    /// a run of records of the size a transaction's are written in.
    fn take(&self, first: u64, deltas: &[u8]) -> Result<()> {
        let appended = self.append(first, deltas);
        if let Err(e) = &appended {
            // The index holds what the log lacks (RULES.md D25).
            self.tx.stop_changes(e);
        }
        appended
    }
}

impl Sink {
    /// `take`'s work.
    fn append(&self, mut first: u64, deltas: &[u8]) -> Result<()> {
        let mut rest = Bytes::new(deltas);
        let most = wholes::cut_of(&self.index).unwrap_or(HELD_BYTES);
        while !rest.is_empty() {
            let (n, piece) = piece(&mut rest, most)?;
            let change = Change::Linked { index: self.index.clone(), first, deltas: piece.to_vec() };
            let record = Record { tx: NO_TRANSACTION, change };
            record.sized()?;
            if wholes::reaches_log(&self.index) {
                self.log.append(&record.encode())?;
            }
            first = first.saturating_add(n);
        }
        Ok(())
    }
}

/// The deltas at the front of `rest` that fit in `most` bytes, at least
/// one, taken, and their count.
fn piece<'a>(rest: &mut Bytes<'a>, most: usize) -> Result<(u64, &'a [u8])> {
    let all = rest.rest();
    let mut n = 0_u64;
    while !rest.is_empty() {
        let before = rest.rest();
        rest.delta()?;
        let used = all.len().saturating_sub(rest.rest().len());
        if n > 0 && used > most {
            *rest = Bytes::new(before);
            break;
        }
        n = n.saturating_add(1);
    }
    let used = all.len().saturating_sub(rest.rest().len());
    Ok((n, all.get(..used).unwrap_or_default()))
}

impl State {
    /// Links index `name`, `index`, to the log, if the log holds its
    /// structure and there is a log. If `whole`, its first run is its
    /// whole structure, as once it is built. What it appended is synced,
    /// as no commit follows it.
    ///
    /// # Errors
    ///
    /// The index's, and the log's.
    pub(super) fn link_index(&self, name: &str, index: &dyn Index, whole: bool) -> Result<()> {
        // One that lost the stream is linked again by a run of its whole.
        let Some(log) = self.log.as_ref().filter(|_| whole || index.logs_structure()) else { return Ok(()) };
        let sink = Sink { log: Arc::clone(log), tx: Arc::clone(&self.tx), index: name.to_owned() };
        let from = log.end();
        index.link_to(Some(Arc::new(sink)), whole)?;
        self.sync_linked(&**log, from)
    }

    /// \[DESIGN\] (RULES.md D1584) Syncs the records of `log` appended from
    /// `from`, if any, the changes an index made of its structure outside
    /// any transaction. A part a member reads waits for the log through
    /// its end, and the group sends a member only what is synced, so no
    /// record is left for a later commit to sync. A database following
    /// another's log syncs nothing of it.
    ///
    /// # Errors
    ///
    /// As `Transactions::sync`.
    pub(super) fn sync_linked(&self, log: &dyn Log, from: Lsn) -> Result<()> {
        let end = log.end();
        if end <= from || self.tx.follows() {
            return Ok(());
        }
        self.tx.sync(log, Lsn(end.0.saturating_sub(1)))
    }

    /// Links each index to the log, as `link_index`.
    ///
    /// # Errors
    ///
    /// As `link_index`, the first; the others are linked still.
    pub(super) fn link_indexes(&self, whole: bool) -> Result<()> {
        let mut failed = None;
        for (name, index) in &self.indexes {
            if let Err(e) = self.link_index(name, &**index, whole) {
                failed = failed.or(Some(e));
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// \[DESIGN\] (RULES.md D1584) What of index `name` recovery and a copy
    /// following mend from the rows they replay: the index, unless the log
    /// holds its structure, and then the part of it taking the rows, if it
    /// has one (`Index::unlogged_part`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index.
    pub(super) fn mended_part(&self, name: &str) -> Result<Option<Arc<dyn Index>>> {
        let index = self.index_of(name)?;
        if !index.logs_structure() {
            return Ok(Some(Arc::clone(index)));
        }
        Ok(Arc::clone(index).unlogged_part())
    }

    /// \[DESIGN\] (RULES.md D1584) What of index `name` recovery mends and
    /// takes back from. A database following its primary mends what it
    /// would (`mended_part`), as the primary's deltas take back what its own
    /// undo took back. Any other database mends the whole index, a structure
    /// its log holds among it. Its log holds no delta of a change undone only
    /// as recovery undoes it, nor of a collection the crash lost, so its
    /// recovery takes those entries back itself, each removal a delta its log
    /// then holds as any other.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index.
    pub(super) fn recovered_part(&self, name: &str) -> Result<Option<Arc<dyn Index>>> {
        if self.tx.follows() {
            return self.mended_part(name);
        }
        Ok(Some(Arc::clone(self.index_of(name)?)))
    }

    /// \[DESIGN\] (RULES.md D1584) What of index `name` a collection takes
    /// a version's entries from. A database following takes them only from
    /// what it mends (`mended_part`), as its primary's records take them
    /// from a structure the log holds. Any other borrows the index, so a
    /// collection counts no reference to it. None if there is no such index.
    pub(crate) fn collected_part(&self, name: &str) -> Option<std::borrow::Cow<'_, Arc<dyn Index>>> {
        if self.tx.follows() {
            self.mended_part(name).ok().flatten().map(std::borrow::Cow::Owned)
        } else {
            self.index_of(name).ok().map(std::borrow::Cow::Borrowed)
        }
    }

    /// \[DESIGN\] (RULES.md D1584) Fills from its table's rows the part
    /// taking the rows of each index of `replayed`, those a definition
    /// replayed made, that `whole` chooses.
    ///
    /// # Errors
    ///
    /// As `load_index`.
    pub(super) fn fill_unlogged_parts(&self, replayed: &[String], whole: &dyn Fn(&IndexDesc) -> bool) -> Result<()> {
        let names: std::collections::BTreeSet<&String> = replayed.iter().collect();
        for name in names {
            let Some(ix) = self.catalog.index(name).cloned().filter(|ix| whole(ix)) else { continue };
            let Some(part) = self.mended_part(name)? else { continue };
            self.load_index(&part, &ix, Timestamp::MAX)?;
        }
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1584) Whether the log holds the structure of
    /// index `ix`.
    pub(super) fn logs(&self, ix: &IndexDesc) -> bool {
        self.index_of(&ix.name).is_ok_and(|i| i.logs_structure())
    }

    /// \[DESIGN\] (RULES.md D1584) The index `spec` describes, made again
    /// as its definition is replayed. One whose structure the log holds is
    /// followed in the log by a run of its whole, which empties a copy
    /// first, so it is not built of its rows. Only its part the log does
    /// not hold is, and it holds a run begun until that run ends, so it is
    /// read by no search and built of its rows to serve if the run never
    /// comes. Any other is built of its rows (`State::create_index`).
    ///
    /// # Errors
    ///
    /// As `State::create_index`.
    pub(super) fn replay_index(&mut self, spec: &IndexSpec) -> Result<()> {
        if self.catalog.partitioning().is_partitioned(&spec.table) {
            return self.create_index(spec);
        }
        let (index, ix, built) = self.define_index(spec)?;
        if built {
            return Ok(());
        }
        let part = if index.logs_structure() {
            index.begin_run();
            Arc::clone(&index).unlogged_part()
        } else {
            Some(index)
        };
        part.map_or(Ok(()), |part| self.load_index(&part, &ix, Timestamp::MAX))
    }

    /// Links index `name` to the log once built, as `link_index`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index. As `link_index`.
    pub(super) fn link_built(&self, name: &str) -> Result<()> {
        self.link_index(name, &**self.index_of(name)?, true)
    }
}

impl Database {
    /// Sets `log` as the log of a database opened from its files. Of one
    /// `recovered` to serve, each index whose structure is logged is
    /// logged whole (RULES.md D1584), as what recovery mended of it was
    /// made before its log was set.
    ///
    /// # Errors
    ///
    /// As `set_log` and `link_indexes`.
    pub(super) fn set_log_opened(&self, log: Arc<dyn Log>, recovered: bool) -> Result<()> {
        self.set_log(log)?;
        if recovered {
            self.snapshot()?.link_indexes(true)?;
        }
        Ok(())
    }

    /// Has index `name` apply the deltas `deltas`, numbered from `first`,
    /// as the log replays them at `at`. An index that loses the stream, as
    /// a change of a part it never held, is told of as a warning and built
    /// again of its rows. It then waits for a run of its whole structure,
    /// so its fingerprint differs from its primary's until one comes, and
    /// the replay goes on.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index. The index's, applying them
    /// or built again.
    pub(super) fn apply_linked(&self, name: &str, (first, deltas): (u64, &[u8]), at: Lsn) -> Result<()> {
        let index = Arc::clone(self.snapshot()?.index_of(name)?);
        #[cfg(feature = "test-hooks")]
        wholes::scrambled(name, first, &*index);
        if index.apply_linked(first, deltas)? == Applied::Taken {
            return Ok(());
        }
        self.emit(&Event::IndexUnfollowed { index: name.to_owned(), at: at.0 });
        self.change(|st| {
            st.rebuild_indexes_where(|ix| ix.name == name)?;
            st.index_of(name)?.await_whole();
            Ok(())
        })
    }

    /// \[DESIGN\] (RULES.md D1584) Builds again of its rows each index
    /// holding a run of its whole a crash cut, as a database following
    /// that is promoted serves, and no log brings the rest of that run.
    /// Gives their names, for `log_wholes`. \[DESIGN\] (RULES.md D4287)
    /// Each is filled as CREATE INDEX fills one, by its inserts, so the
    /// promotion waits on the build its primary made.
    ///
    /// # Errors
    ///
    /// A database closed. As `State::rebuild_indexes_where`.
    pub(super) fn build_cut_runs(&self) -> Result<Vec<String>> {
        let now = self.snapshot()?;
        let cut: Vec<String> = now.indexes.iter().filter(|(_, i)| i.whole_run() == Some(false)).map(|(n, _)| n.clone()).collect();
        drop(now);
        if !cut.is_empty() {
            self.change(|st| st.rebuild_indexes_as(|ix| cut.contains(&ix.name), LoadKind::BesideWriters))?;
        }
        Ok(cut)
    }

    /// \[DESIGN\] (RULES.md D1584) Logs a run of the whole of each index
    /// `names` names, so the members following hold what it was built of.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index. The index's, and the log's.
    pub(super) fn log_wholes(&self, names: &[String]) -> Result<()> {
        let st = self.snapshot()?;
        names.iter().try_for_each(|name| st.link_index(name, &**st.index_of(name)?, true))
    }

    /// \[DESIGN\] (RULES.md D1584) The number of the last change of index
    /// `name`'s structure logged or applied, and its fingerprint, for a
    /// test to compare across copies.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index.
    #[cfg(feature = "test-hooks")]
    pub fn linked_stamp(&self, name: &str) -> Result<(Option<u64>, Option<u64>)> {
        let st = self.snapshot()?;
        let index = st.index_of(name)?;
        Ok((index.structure_seq(), index.fingerprint()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::linked::put_varint;

    /// Frames each of `deltas`, as a queue holds them.
    fn framed(deltas: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for d in deltas {
            put_varint(&mut out, u64::try_from(d.len()).unwrap());
            out.extend_from_slice(d);
        }
        out
    }

    /// Verifies: [DESIGN] RULES.md D1584 (MC/DC of `piece`'s cut). A run
    /// is cut into pieces of at most HELD_BYTES, none empty, a delta longer
    /// than that alone in its piece, and the pieces hold the run in order.
    #[test]
    fn a_run_is_cut_in_pieces_of_held_bytes() {
        let big = vec![7_u8; HELD_BYTES];
        let small = vec![1_u8; 10];
        let run = framed(&[small.clone(), big.clone(), small.clone(), small.clone()]);
        let mut rest = Bytes::new(&run);
        let mut pieces = Vec::new();
        while !rest.is_empty() {
            pieces.push(piece(&mut rest, HELD_BYTES).unwrap());
        }
        let counts: Vec<u64> = pieces.iter().map(|p| p.0).collect();
        assert_eq!(counts, [1, 1, 2]);
        assert_eq!(pieces.iter().flat_map(|p| p.1.iter().copied()).collect::<Vec<_>>(), run);
        let alone = framed(std::slice::from_ref(&small));
        assert_eq!(piece(&mut Bytes::new(&alone), HELD_BYTES).unwrap(), (1, alone.as_slice()));
        assert!(piece(&mut Bytes::new(&[5, 1]), HELD_BYTES).is_err(), "cut short");
    }
}
