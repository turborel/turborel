//! \[EXTENSION\] (RULES.md D3774) An index join into a table whose rows
//! lie on other ranges too. The planner probes such a table by its whole
//! primary key alone (`physical/indexed.rs`), so each probe's key goes to
//! one range. The join reads its outer rows ahead, a batch at a time
//! (CLUSTER.BATCH_CHANGES), and probes a key its own range holds as any
//! index join does. The keys of other ranges go together, each range's in
//! one message (`span/got.rs`), every range asked at once, and each outer
//! row is joined with the row its key found there, if one did.

use std::collections::{HashMap, HashSet, VecDeque};

use super::super::super::reach::table_reaches;
use super::super::super::{Db, RowIter};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::index::Probe;
use crate::physical::JoinProbe;
use crate::span::branches::Batch;
use crate::span::got::Asked;
use crate::span::keys::Keyed;
use crate::span::queued::{Route, route};
use crate::storage::Row;
use crate::txn::TxId;
use crate::value::CompOp;

/// An outer row, and of a key another range holds, the row found there,
/// none if none was. It is probed here if it has no such key.
pub(super) type Ahead = (Row, Option<Option<Row>>);

/// The outer rows read ahead of an index join into a table whose rows lie
/// on other ranges too, and how their keys are found there.
pub(super) struct Remote {
    db: Db,
    tx: TxId,
    table: QualifiedName,
    keyed: Keyed,
    /// The columns of the primary key.
    width: usize,
    located: bool,
    ahead: VecDeque<Ahead>,
}

impl Remote {
    /// What reads ahead of a join probing `table` with `probe`, if its rows
    /// lie on other ranges too and `probe` is of its whole primary key.
    pub(super) fn of(db: &Db, tx: TxId, (table, probe, located): (&QualifiedName, &JoinProbe, bool)) -> Option<Remote> {
        if !table_reaches(db, table) {
            return None;
        }
        let desc = db.catalog.table(table)?;
        let keyed = Keyed::of(desc)?;
        let width = desc.primary_key()?.len();
        let JoinProbe::Prefix(keys) = probe else { return None };
        (keys.len() == width).then(|| Remote { db: db.clone(), tx, table: table.clone(), keyed, width, located, ahead: VecDeque::new() })
    }

    /// The next outer row of `left`, read ahead a batch at a time, with the
    /// row its key found on another range if another holds it.
    ///
    /// # Errors
    ///
    /// The outer rows'; those of binding a probe; a branch's.
    pub(super) fn next(&mut self, left: &mut RowIter, probe: &JoinProbe) -> Result<Option<Ahead>> {
        if self.ahead.is_empty() {
            self.read_ahead(left, probe)?;
        }
        Ok(self.ahead.pop_front())
    }

    /// The key `bound`, a probe bound of an outer row, reads, and its
    /// values, if it is of the whole primary key and another range holds
    /// it. A key of one column is bound as a comparison for equality
    /// (`JoinProbe::bind`), one of more as a prefix.
    fn remote_key(&self, bound: Option<Probe>) -> Result<Option<Asked>> {
        let equal = match bound {
            Some(Probe::Prefix { equal, then: None }) => equal,
            Some(Probe::Compare { op: CompOp::Eq, value }) => vec![value],
            _ => return Ok(None),
        };
        if equal.len() != self.width {
            return Ok(None);
        }
        let key = self.keyed.key_of(&equal)?;
        Ok(match route(self.db.jobs.ranging(), &key)? {
            Route::Here => None,
            Route::Range(_) => Some((key, equal)),
        })
    }

    /// Reads a batch of outer rows, and finds on other ranges the rows of
    /// the keys they hold.
    fn read_ahead(&mut self, left: &mut RowIter, probe: &JoinProbe) -> Result<()> {
        let ranging = self.db.jobs.ranging();
        let batch = Batch::of(&self.db.settings);
        let (mut asked, mut seen): (Vec<Asked>, HashSet<Vec<u8>>) = (Vec::new(), HashSet::new());
        let mut keys: Vec<Option<Vec<u8>>> = Vec::new();
        while self.ahead.len() < batch.changes {
            let Some(l) = left.next().transpose()? else { break };
            let key = self.remote_key(probe.bind(&l, self.width)?)?;
            if let Some((key, equal)) = &key
                && seen.insert(key.clone())
            {
                asked.push((key.clone(), equal.clone()));
            }
            let key = key.map(|(key, _)| key);
            keys.push(key);
            self.ahead.push_back((l, None));
        }
        if asked.is_empty() {
            return Ok(());
        }
        let Some(txn) = ranging.keeper(self.tx) else { return Ok(()) };
        let rows = txn.spanned(|spanned| match spanned {
            Some(spanned) => spanned.got(ranging, &self.table, asked),
            None => Ok(Vec::new()),
        })??;
        let mut found: HashMap<Vec<u8>, Row> = HashMap::with_capacity(rows.len());
        for mut row in rows {
            let key = self.keyed.key(&row)?;
            if !self.located {
                row.pop();
            }
            found.insert(key, row);
        }
        for ((_, there), key) in self.ahead.iter_mut().zip(keys) {
            if let Some(key) = key {
                *there = Some(found.get(&key).cloned());
            }
        }
        Ok(())
    }
}
