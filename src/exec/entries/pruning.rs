//! \[DESIGN\] Index entries of rows gone for every reader, taken back by
//! the scan that meets them (RULES.md D837). A row whose newest version is
//! a deletion committed at or before the horizon is seen by no snapshot
//! open or to come, so each of its index entries is garbage, which its
//! collection would take back by the same call (`Index::remove`,
//! `txn/end.rs`). A queue's deletions pile up at the low end of its key's
//! range, where every search for its first entry begins, so a scan that
//! takes back what it passes leaves the next a shorter way, however far
//! collection is behind. Collection, finding an entry gone, has nothing
//! to take back. Recovery and undo are not changed. No change of an open
//! transaction is taken back, and nothing a crash could lose is logged,
//! as collection logs nothing.
//!
//! The same reads mend the hints of the entries they read rows through.
//! An entry whose hint the read found stale, or none, is given the leaf
//! that answered the read (RULES.md D3870), as no entry's key or row
//! changes and nothing is logged, a pruning's terms.

use std::sync::Arc;

use crate::engine::key::decode_key;
use crate::index::{Index, Key};
use crate::storage::RowId;
use crate::txn::{Timestamp, Transactions};
use crate::value::DataType;

/// What a scan of an index needs to take back the entries of rows gone
/// for every reader, which is the index and the horizon, read again only when a
/// deletion is later than the one last read.
pub(in crate::exec) struct Pruning {
    index: Arc<dyn Index>,
    tx: Arc<Transactions>,
    horizon: Timestamp,
}

impl Pruning {
    /// Of a scan of `index`, under the transactions `tx`.
    pub(in crate::exec) fn of(index: &Arc<dyn Index>, tx: &Arc<Transactions>) -> Pruning {
        Pruning { index: Arc::clone(index), tx: Arc::clone(tx), horizon: 0 }
    }

    /// Takes back the entry of row `id` under `key` if the read that found
    /// no row found it `gone`, a deletion committed at or before the
    /// horizon, and returns whether it did. A snapshot taken later is never
    /// before the horizon, so one read before stays true. A horizon read
    /// lower, as one is while a transaction begins (`txn/clock.rs`), is not
    /// kept.
    pub(in crate::exec) fn prune(&mut self, gone: Option<Timestamp>, key: &Key, id: RowId) -> bool {
        let Some(at) = gone else { return false };
        if at > self.horizon {
            self.horizon = self.horizon.max(self.tx.horizon());
        }
        if at > self.horizon {
            return false;
        }
        // An entry that cannot be taken back now stays collection's, as
        // every entry no scan meets is.
        self.index.remove(key, id).is_ok()
    }

    /// \[DESIGN\] (RULES.md D3870) Gives the entry of row `id` under `key`
    /// the leaf the read that found the row found it in, if its hint was
    /// stale or none (`Index::mend_hint`). As a pruning, it changes no
    /// entry's key or row, and logs nothing.
    pub(in crate::exec) fn mend(&self, key: &Key, id: RowId) {
        self.index.mend_hint(key, id);
    }

    /// As `mend`, of an entry whose key is the bytes `key`.
    pub(in crate::exec) fn mend_encoded(&self, key: &[u8], id: RowId) {
        self.index.mend_hint_encoded(key, id);
    }

    /// As `prune`, of an entry whose key is the bytes `key` of columns of
    /// `types` (`entries::fetch_encoded`), decoded only if the row is gone.
    /// A key that cannot be decoded is left, the entry collection's.
    pub(in crate::exec) fn prune_encoded(&mut self, gone: Option<Timestamp>, (key, types): (&[u8], &[DataType]), id: RowId) -> bool {
        if gone.is_none() {
            return false;
        }
        let Ok(values) = decode_key(key, types) else { return false };
        self.prune(gone, &Key(values), id)
    }
}

#[cfg(test)]
mod tests;
