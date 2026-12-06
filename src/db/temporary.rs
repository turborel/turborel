//! \[EXTENSION\] Temporary tables [ISO/IEC 9075:1992 §4.9, §11.3]. Each
//! session has its own instance of each.
//!
//! A temporary table is defined in a schema as a persistent one is. Its
//! definition is logged and kept by checkpoints. Its rows are each
//! session's, "effectively empty at the start of an SQL-session" and gone
//! at its end [§4.9]. So the definitions a session's statements see
//! (`Session::with_temporaries`) give each temporary table the session's
//! own instance, with its rows, indexes and lock. Those of the definition
//! stay empty.
//!
//! An instance's rows are made when a transaction of the session first
//! reads or writes it. Its entries of each index are made when its session
//! first sees the index (`Rows_::entries`). Both live in its pages, with
//! the older versions its transactions keep (`db/temporary/undo.rs`), as
//! `db/temporary/pages.rs` says (RULES.md D49). No change to an instance is
//! logged, because none is recovered [§4.9].
//!
//! A table of ON COMMIT DELETE ROWS is emptied as each transaction ends
//! [§14.3 GR3]. After a commit it is as the DELETE of GR3 leaves it. After a
//! rollback it is as it was before the transaction, which is empty too. One
//! of ON COMMIT PRESERVE ROWS is collected then by its session
//! (`Instance::collect`). ALTER TABLE of a temporary table changes each
//! session's instance (`db/temporary/uses.rs`, `db/temporary/reshape.rs`).

mod pages;
mod reshape;
mod storage;
mod undo;
mod uses;

pub(crate) use uses::Uses;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use super::{Session, State, rule};
use crate::catalog::{Catalog, IndexDesc, QualifiedName, TableDesc, TemporaryKind};
use crate::error::Result;
use crate::index::Index;
use crate::settings::{MEMORY_WORK_BYTES, held_bytes};
use crate::storage::TableStorage;
use crate::sync::lock_builtin;
use crate::txn::{Sharing, TableLock, Timestamp, TxId, remove_entries};
use pages::Place;
use storage::{Entries, Rows_};

/// A session's instances of the temporary tables, each by its table and
/// the generation of its definition.
type Instances = Mutex<HashMap<(QualifiedName, u32), Instance>>;

/// A session's instances of the temporary tables, which `Uses` notes, and
/// its declared local temporary tables (`db/declared.rs`).
#[derive(Default)]
pub(super) struct Temporaries {
    made: Arc<Instances>,
    pub(super) declared: Mutex<super::declared::Declared>,
    /// \[DESIGN\] The last catalog found to define no temporary table,
    /// kept weakly so no other catalog takes its place in memory while it
    /// is kept. Every statement looks, twice, and a catalog does not
    /// change, so it is looked through once (RULES.md D3710).
    plain: Mutex<Option<Weak<dyn Catalog>>>,
}

/// One instance, with its rows, its entries of each index, and its lock.
#[derive(Clone)]
struct Instance {
    rows: Arc<Rows_>,
    lock: Arc<TableLock>,
}

impl Session {
    /// [ISO/IEC 9075:1992 §4.9] `published`, with the session's declared
    /// local temporary tables (`db/declared.rs`), and each temporary table
    /// in it as this session's own instance. An instance is made the first
    /// time its table is seen, with its entries of each index of the table
    /// (`Rows_::entries`). It is forgotten once its definition is gone or of
    /// an earlier generation, unless a transaction is altering the table,
    /// since that may roll back. Pages an instance makes from then on take
    /// the session's MEMORY.WORK_BYTES as it is now
    /// (`Session::instance_place`).
    pub(super) fn with_temporaries(&self, published: Arc<State>) -> Arc<State> {
        let st = self.with_declared(published);
        let mut plain = lock_builtin(&self.temporaries.plain);
        let seen = plain.as_ref().is_some_and(|p| std::ptr::addr_eq(p.as_ptr(), Arc::as_ptr(&st.catalog)));
        let temporary: Vec<TableDesc> = if seen { Vec::new() } else { st.catalog.temporary_tables().into_iter().cloned().collect() };
        if temporary.is_empty() {
            if !seen {
                *plain = Some(Arc::downgrade(&st.catalog));
            }
            lock_builtin(&self.temporaries.made).clear();
            return st;
        }
        drop(plain);
        st.temporaries.enlist(&self.temporaries.made);
        let altering = st.temporaries.altering();
        let place = self.instance_place(&st);
        let instances: Vec<(TableDesc, Instance)> = {
            let mut made = lock_builtin(&self.temporaries.made);
            made.retain(|(name, generation), _| {
                temporary.iter().any(|t| t.name == *name && (*generation >= t.generation || altering.contains(name)))
            });
            let mut instances = Vec::new();
            for desc in temporary {
                let key = (desc.name.clone(), desc.generation);
                let instance = made.entry(key).or_insert_with(|| Instance::of(&desc, (&place, &st.temporaries))).clone();
                instances.push((desc, instance));
            }
            instances
        };
        let mut copy = State::clone(&st);
        for (desc, instance) in instances {
            instance.rows.resize_pages(place.bytes);
            let indexes: Vec<IndexDesc> = st.catalog.indexes(&desc.name).into_iter().cloned().collect();
            for (name, entries) in instance.rows.entries(&indexes, &st.methods) {
                let entries: Arc<dyn Index> = entries;
                copy.indexes.insert(name, entries);
            }
            let rows: Arc<dyn TableStorage> = Arc::<Rows_>::clone(&instance.rows);
            copy.storage.insert(Arc::new(desc.name.clone()), rows);
            copy.locks.insert(desc.name, instance.lock);
        }
        Arc::new(copy)
    }

    /// [ISO/IEC 9075:1992 §14.3 GR3] Its transaction, `tx` if it had one,
    /// has ended. Each instance of ON COMMIT DELETE ROWS is emptied, and
    /// each other is collected (`Instance::collect`). The temporary tables
    /// of `st` the transaction altered are used again.
    pub(super) fn temporaries_ended(&self, st: &State, tx: Option<TxId>) {
        if let Some(tx) = tx {
            st.temporaries.ended(tx);
        }
        let instances: Vec<Instance> = lock_builtin(&self.temporaries.made).values().cloned().collect();
        for instance in instances {
            if instance.rows.desc.temporary.is_some_and(|t| t.delete_rows) {
                instance.rows.emptied();
            } else {
                instance.collect();
            }
        }
    }

    /// \[DESIGN\] Where an instance it makes of `st`'s tables keeps its
    /// pages (RULES.md D49). That is a pool of its MEMORY.WORK_BYTES, its
    /// own setting if it has one, of `st`'s budget, over a file of `st`'s
    /// temporary files.
    pub(super) fn instance_place(&self, st: &State) -> Place {
        let bytes = held_bytes(st.settings.effective(MEMORY_WORK_BYTES, &self.own.borrow()).0);
        Place { budget: Arc::clone(&st.memory), work: Arc::clone(&st.work), bytes, rankings: st.rankings.closure() }
    }
}

/// [ISO/IEC 9075:1992 §11.8 SR4, SR5; §11.9 SR3, SR4] Checks that `from`
/// may refer to `to`, as a foreign key or a CHECK does, citing the Syntax
/// Rules `kinds` and `rows`. A persistent table refers to persistent ones
/// alone. A global temporary table refers to global ones. A created local
/// one refers to those or to created local ones. A declared one refers to
/// any temporary one. One whose rows a commit keeps refers to none whose
/// rows it deletes.
///
/// # Errors
///
/// SQLCODE -103 if it may not.
pub(super) fn may_refer(from: &TableDesc, to: &TableDesc, (kinds, rows): (&str, &str)) -> Result<()> {
    let (of, at) = (from.temporary.map(|t| t.kind), to.temporary.map(|t| t.kind));
    let kind_fits = match of {
        None => at.is_none(),
        Some(TemporaryKind::Global) => at == Some(TemporaryKind::Global),
        Some(TemporaryKind::CreatedLocal) => matches!(at, Some(TemporaryKind::Global | TemporaryKind::CreatedLocal)),
        Some(TemporaryKind::Declared) => at.is_some(),
    };
    if !kind_fits {
        return Err(rule(format!(
            "[ISO/IEC 9075:1992 {kinds}] {} may not refer to {}: a {} table, to a {} one",
            from.name,
            to.name,
            kind_of(of),
            kind_of(at)
        )));
    }
    let deletes = |t: &TableDesc| t.temporary.is_some_and(|t| t.delete_rows);
    if deletes(to) && !deletes(from) {
        return Err(rule(format!(
            "[ISO/IEC 9075:1992 {rows}] {} keeps its rows at commit, so may not refer to {}, whose rows a commit deletes",
            from.name, to.name
        )));
    }
    Ok(())
}

/// How a table of `kind` is called, `None` being a persistent one.
fn kind_of(kind: Option<TemporaryKind>) -> &'static str {
    match kind {
        None => "persistent base",
        Some(TemporaryKind::Global) => "global temporary",
        Some(TemporaryKind::CreatedLocal) => "created local temporary",
        Some(TemporaryKind::Declared) => "declared local temporary",
    }
}

impl Instance {
    /// \[DESIGN\] Removes every version of its rows superseded or deleted,
    /// and their index entries with them, as its session's transaction has
    /// ended. No transaction of another session reads an instance, and none
    /// of its own is open. So none can read them, whatever the database's
    /// horizon (RULES.md D49). A failure leaves them for its next end.
    fn collect(&self) {
        let Some(rows) = self.rows.made() else { return };
        let entries = self.rows.all_entries();
        // Each version has entries of its own, because no write of an
        // instance notes the columns it kept (RULES.md D443).
        let indexes: Vec<(&dyn Index, &IndexDesc, Sharing)> = entries
            .iter()
            .map(|entries| {
                let index: &dyn Index = &**entries;
                (index, &entries.index, Sharing::NONE)
            })
            .collect();
        // An entry not taken back is left. No index-only scan reads an
        // instance, so its readers check the rows of its entries.
        let _ = rows.gc(Timestamp::MAX, &mut |id, row, kept| remove_entries(&indexes, id, &row, kept).is_empty());
    }

    /// An instance of `desc`, its rows and entries made as they are first
    /// used, in pages at `place`, written as `uses` lets.
    fn of(desc: &TableDesc, (place, uses): (&Place, &Arc<Uses>)) -> Instance {
        Instance { rows: Arc::new(Rows_::new(desc, place, uses)), lock: Arc::default() }
    }

    /// `st`, with this instance as table `name`'s. It gives its rows and
    /// lock and, if `written`, its entries of each index `st` gives the
    /// table.
    fn on(&self, st: &State, name: &QualifiedName, written: bool) -> Arc<State> {
        let mut copy = State::clone(st);
        let entries = if written {
            let indexes: Vec<IndexDesc> = st.catalog.indexes(name).into_iter().cloned().collect();
            self.rows.entries(&indexes, &st.methods)
        } else {
            Vec::new()
        };
        self.put(&mut copy, name, entries);
        Arc::new(copy)
    }

    /// Makes it table `name`'s in `st`, with its rows and lock, and
    /// `entries`, its entries of indexes by name.
    fn put(&self, st: &mut State, name: &QualifiedName, entries: Vec<(String, Arc<Entries>)>) {
        for (index, of) in entries {
            let of: Arc<dyn Index> = of;
            st.indexes.insert(index, of);
        }
        let rows: Arc<dyn TableStorage> = Arc::<Rows_>::clone(&self.rows);
        st.storage.insert(Arc::new(name.clone()), rows);
        st.locks.insert(name.clone(), Arc::clone(&self.lock));
    }
}

// Unit tests of an instance's collection (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
