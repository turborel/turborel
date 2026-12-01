//! \[DESIGN\] A diagnostic that checks an index against its table (RULES.md
//! D1497). Each entry the index holds is matched with a row of its table
//! under the row's key now, and each row the index should hold with an
//! entry. A B-tree's or a hash index's entries are matched by key and row.
//! The other methods hold no key a row's values give as they are, a vector
//! quantized or a document's terms, so theirs are matched by row alone.
//! An index recovery mended holds what one built on the table would,
//! so the check finds no entry stale and none missing. It reads the whole
//! index and the whole table, and keeps a hash of each entry's key and its
//! row, so it is for tests and for a database at rest.

use std::cmp::Ordering;
use std::sync::Arc;

use crate::db::{Database, State, api};
use crate::error::Result;
use crate::hash::xxhash::xxh3_64;
use crate::index::{Key, KeyOrder, Probe};
use crate::storage::RowId;
use crate::txn::NO_TRANSACTION;
use crate::value::codec::put_value;

/// What a check of an index against its table found
/// (`Database::index_consistency`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Consistency {
    /// The entries the index holds.
    pub entries: u64,
    /// The rows of its table it should hold an entry of.
    pub rows: u64,
    /// Entries no row of the table has under its key now.
    pub stale: u64,
    /// Rows the index holds no entry of under their key now.
    pub missing: u64,
    /// Whether entries were matched by key and row, not by row alone.
    pub by_key: bool,
}

impl Consistency {
    /// Whether the index holds exactly the entries of its table's rows.
    pub fn whole(&self) -> bool {
        self.stale == 0 && self.missing == 0 && self.entries == self.rows
    }
}

/// The methods whose entries hold the key a row's values give.
const KEYED: [&str; 2] = ["btree", "hash"];

/// The hash of `key`'s values, if `by_key`, and `row`, an entry as the
/// check compares it.
fn entry(key: &Key, row: RowId, by_key: bool) -> (u64, RowId) {
    if !by_key {
        return (0, row);
    }
    let mut bytes = Vec::new();
    for value in &key.0 {
        put_value(&mut bytes, value);
    }
    (xxh3_64(&bytes), row)
}

impl Database {
    /// \[DESIGN\] Checks index `name`, of a table no partition shares, against
    /// its table, as the transactions committed left it (RULES.md D1497).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index, or it is a global index of a
    /// partitioned table; the index's and the table's errors.
    pub fn index_consistency(&self, name: &str) -> Result<Consistency> {
        let st = self.snapshot()?;
        let ix = st.catalog.index(name).ok_or_else(|| api(format!("[DESIGN] no index {name}")))?;
        let table = st.catalog.table(&ix.table).ok_or_else(|| api(format!("[DESIGN] no table of index {name}")))?;
        let own = st.table_indexes(&ix.table).into_iter().any(|(own, partition)| own.name == ix.name && partition.is_none());
        if !own {
            return Err(api(format!("[DESIGN] index {name} is a global index, which the check does not read")));
        }
        let by_key = KEYED.iter().any(|m| m.eq_ignore_ascii_case(&ix.method));
        let held = held(&st, name, by_key)?;
        let columns: Vec<usize> = (0..table.columns.len()).collect();
        let mut wanted = Vec::new();
        for read in Arc::clone(st.storage_of(&ix.table)?).scan(NO_TRANSACTION, &columns) {
            let (id, row) = read?;
            if let Some(key) = ix.entry_of(&row) {
                wanted.push(entry(&key, id, by_key));
            }
        }
        wanted.sort_unstable();
        Ok(Consistency { by_key, ..compared(&held, &wanted) })
    }
}

/// The entries index `name` of `st` holds, sorted, by key and row if
/// `by_key`.
fn held(st: &State, name: &str, by_key: bool) -> Result<Vec<(u64, RowId)>> {
    let mut held = Vec::new();
    for read in Arc::clone(st.index_of(name)?).search(&Probe::All, KeyOrder::Ascending) {
        let (key, row) = read?;
        held.push(entry(&key, row, by_key));
    }
    held.sort_unstable();
    Ok(held)
}

/// What `held` has that `wanted` lacks, and the reverse, both sorted.
fn compared(held: &[(u64, RowId)], wanted: &[(u64, RowId)]) -> Consistency {
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let (mut h, mut w, mut stale, mut missing) = (0, 0, 0_u64, 0_u64);
    loop {
        let order = match (held.get(h), wanted.get(w)) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => break,
        };
        match order {
            Ordering::Equal => (h, w) = (h.saturating_add(1), w.saturating_add(1)),
            Ordering::Less => (h, stale) = (h.saturating_add(1), stale.saturating_add(1)),
            Ordering::Greater => (w, missing) = (w.saturating_add(1), missing.saturating_add(1)),
        }
    }
    Consistency { entries: count(held.len()), rows: count(wanted.len()), stale, missing, by_key: true }
}
