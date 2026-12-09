//! \[EXTENSION\] CREATE INDEX on a table that transactions go on writing
//! (RULES.md D27).
//!
//! An index holds an entry for every run of versions of a row that has its
//! key. Garbage collection takes the entry back when it removes the run's
//! last version (`Index`, RULES.md D443). The build counts each version it
//! finds, and notes so (`TableLock::filled`). An index is built while
//! transactions write the table, without stopping them, in three steps.
//!
//! 1. It is published with the gate shut, so no write or commit is half
//!    done. It is then in the catalog, being built. Every write from then
//!    on keeps it up to date under its transaction's undo, but no query
//!    reads it. Its table's definitions are marked changed. A transaction
//!    that wrote the table before can then neither commit nor go on, and is
//!    refused with SQLCODE -911, to run again (`Txn::check_definitions`).
//!    The build takes its snapshot at that moment.
//! 2. It is filled with an entry for every version committed by that
//!    snapshot that a reader may read or garbage collection will report
//!    (`TableStorage::versions`). Later versions are their writers' to add.
//!    The table's garbage is not collected meanwhile, and no checkpoint is
//!    taken.
//! 3. It is published ready to read, and logged. If filling fails, it is
//!    taken out of the catalog instead. Its structure stays, for the undo
//!    of the writes that kept it up to date.
//!
//! A table whose engine leaves concurrency to the coordinator keeps no
//! versions, so its index is built under the table's exclusive lock.

mod accuracy;
mod consistency;

use std::sync::Arc;

mod expressions;

pub(super) use expressions::{key_positions, unbound_keys};

use super::{Database, State, api, qualified_name};
use crate::catalog::{IndexDesc, QualifiedName};
use crate::error::{Code, Result, SqlError, fail};
use crate::index::xml::XmlLookup;
use crate::index::{Index, KeyOrder, Probe};
use crate::log::record::Change;
use crate::storage::{Row, TableOption, chosen, needs_rebuild};
use crate::txn::{Concurrency, LockMode, NO_TRANSACTION, TableLock, Timestamp, Transactions, Txn};
use crate::value::Value;
pub use accuracy::AccuracyReport;
pub use consistency::Consistency;

/// \[EXTENSION\] An index to make. It has a name, a table, its columns by
/// name, its method and the method's options it sets (RULES.md D41).
/// `nulls` says whether it holds keys with a null (`IndexDesc::nulls`).
/// Only an index built again in place of a UNIQUE NULLS NOT DISTINCT
/// constraint's index sets it, so that it holds every key the old one held.
/// Each key part that is an expression is given by its place and text
/// (RULES.md D92), and `columns` names the others.
#[derive(Debug, Clone)]
pub(crate) struct IndexSpec {
    pub(crate) name: String,
    pub(crate) table: QualifiedName,
    pub(crate) columns: Vec<String>,
    pub(crate) method: String,
    pub(crate) options: Vec<(String, Value)>,
    pub(crate) nulls: bool,
    pub(crate) expressions: Vec<(usize, String)>,
}

impl IndexSpec {
    /// The definition the log keeps of it.
    pub(super) fn change(&self) -> Change {
        let IndexSpec { name, table, columns, method, options, expressions, .. } = self.clone();
        Change::CreateIndex { name, table, columns, method, options, expressions }
    }
}

/// An index build under way. Until it is dropped, its table counts it and
/// holds its garbage, and the transactions count it and hold checkpoints.
struct Building {
    lock: Arc<TableLock>,
    transactions: Arc<Transactions>,
}

impl Building {
    fn begin(st: &State, table: &QualifiedName) -> Result<Building> {
        let lock = Arc::clone(st.lock_of(table)?);
        lock.hold_collection();
        st.tx.begin_build();
        Ok(Building { lock, transactions: Arc::clone(&st.tx) })
    }
}

impl Drop for Building {
    fn drop(&mut self) {
        self.lock.release_collection();
        self.transactions.end_build();
    }
}

impl State {
    /// The options an index of `method` takes. They are the method's own,
    /// then those plug-ins declared for every index
    /// (`Database::declare_index_option`).
    pub(crate) fn index_options_of(&self, method: &str) -> Vec<TableOption> {
        let own = self.methods.get(method).map(|m| m.index_options()).unwrap_or_default();
        own.into_iter().chain(self.index_options.iter().map(|(_, o)| o.clone())).collect()
    }

    /// Puts index `built`, which is `name` built again, in the place of
    /// `name`. It takes the old one's name and enforces what the old one
    /// enforced. The old structure is discarded, and earlier snapshots
    /// still read it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if either is not there, as when the old one was dropped
    /// meanwhile.
    pub(super) fn swap_index(&mut self, (built, name): (&str, &str)) -> Result<()> {
        let old = self.catalog.index(name).cloned().ok_or_else(|| api(format!("[EXTENSION] index {name} was dropped")))?;
        let new = self.catalog.index(built).cloned().ok_or_else(|| api(format!("[EXTENSION] no index {built}")))?;
        let mut catalog = self.catalog.duplicate();
        catalog.remove_index(built);
        catalog.remove_index(name);
        catalog.add_index(IndexDesc { name: name.to_owned(), unique: old.unique, ..new });
        self.catalog = Arc::from(catalog);
        let structure = self.indexes.remove(built).ok_or_else(|| api(format!("[EXTENSION] no index {built}")))?;
        if let Some(gone) = self.indexes.insert(name.to_owned(), structure) {
            gone.discard();
        }
        Ok(())
    }

    /// Sets index `name`'s options to `options` as the log replays them.
    /// They change in place, unless one fixed when the index is made
    /// changes. Then a new structure is made of the table's rows. It is
    /// never opened from files, which hold the old options. An index
    /// template of a partitioned table takes them as its template.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index, table or method. The
    /// method's errors in making the structure, and the table's in reading
    /// its rows.
    pub(super) fn replay_index_options(&mut self, name: &str, options: Vec<(String, Value)>) -> Result<()> {
        if let Some((table, _)) = self.template(name).filter(|_| self.catalog.index(name).is_none()) {
            return self.set_template(&table, name, Some(options));
        }
        let ix = self.catalog.index(name).cloned().ok_or_else(|| api(format!("[EXTENSION] no index {name}")))?;
        if !needs_rebuild(&self.index_options_of(&ix.method), &ix.options, &options) {
            return self.set_index_options(name, options);
        }
        let table = self.catalog.table(&ix.table).cloned().ok_or_else(|| api(format!("[EXTENSION] no table {}", ix.table)))?;
        let method = Arc::clone(self.methods.get(&ix.method).ok_or_else(|| api(format!("[EXTENSION] no index method {}", ix.method)))?);
        let next = IndexDesc { options, ..ix };
        let structure: Arc<dyn Index> = Arc::from(method.create_on(&next.key_types(&table).unwrap_or_default(), (&table, &next))?);
        // A database opening from its files fills it once the tables are filled (`Database::reopen`).
        if !self.leave_unbuilt(name) {
            self.fill_index(&structure, &next, Timestamp::MAX)?;
        }
        let mut catalog = self.catalog.duplicate();
        catalog.remove_index(name);
        catalog.add_index(next);
        self.catalog = Arc::from(catalog);
        if let Some(gone) = self.indexes.insert(name.to_owned(), structure) {
            gone.discard();
        }
        Ok(())
    }

    /// Sets index `name`'s options to `options` and tells its structure.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index, or table of it.
    pub(super) fn set_index_options(&mut self, name: &str, options: Vec<(String, Value)>) -> Result<()> {
        let ix = self.catalog.index(name).cloned().ok_or_else(|| api(format!("[EXTENSION] no index {name}")))?;
        let table = self.catalog.table(&ix.table).cloned().ok_or_else(|| api(format!("[EXTENSION] no table {}", ix.table)))?;
        let next = IndexDesc { options, ..ix };
        let mut catalog = self.catalog.duplicate();
        catalog.remove_index(name);
        catalog.add_index(next.clone());
        self.catalog = Arc::from(catalog);
        self.index_of(name)?.reconfigure((&table, &next));
        Ok(())
    }

    /// \[EXTENSION\] Drops the index `name`. It goes out of the catalog and
    /// the state, and its structure is discarded (`Index::discard`), so its
    /// storage is released once no snapshot holds it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index, it enforces a UNIQUE
    /// constraint [X3.135-1986 §6.4 GR2], or it is being built.
    pub(super) fn drop_index(&mut self, name: &str) -> Result<()> {
        if self.template(name).is_some() && self.catalog.index(name).is_none() {
            return self.drop_template(name);
        }
        let desc = self.catalog.index(name).ok_or_else(|| api(format!("[EXTENSION] no index {name}")))?;
        // [EXTENSION] A global index enforces one too (RULES.md D157).
        if desc.unique || crate::catalog::is_global_index(name) {
            return fail(
                Code::Api,
                format!("[EXTENSION] the index {name} enforces a UNIQUE constraint of {} [X3.135-1986 §6.4 GR2]", desc.table),
            );
        }
        if self.building.contains(name) {
            return fail(Code::Api, format!("[EXTENSION] the index {name} is being built"));
        }
        let table = desc.table.clone();
        let mut catalog = self.catalog.duplicate();
        catalog.remove_index(name);
        self.catalog = Arc::from(catalog);
        self.prune_comments();
        if let Some(index) = self.indexes.remove(name) {
            index.discard();
        }
        // A statement whose snapshot still has the index must not write
        // the table (`State::prepare_write`).
        self.lock_of(&table)?.definitions_changed(self.generation);
        Ok(())
    }

    /// Takes the index `name` out of the catalog after its build failed.
    /// Its structure stays, for the undo of the writes that kept it up to
    /// date.
    fn forget_index(&mut self, name: &str) {
        let mut catalog = self.catalog.duplicate();
        catalog.remove_index(name);
        self.catalog = Arc::from(catalog);
        self.building.remove(name);
    }
}

/// Whether an index of temporary table `qn` may be of `method`: of one
/// that makes the entries of each session's instance in its pages
/// (`IndexMethod::temporary_indexes`).
///
/// # Errors
///
/// SQLSTATE 42000 if it is of another method.
fn temporary_method(st: &State, qn: &QualifiedName, method: &str) -> Result<()> {
    if st.methods.get(method).is_some_and(|m| m.temporary_indexes().is_some()) {
        return Ok(());
    }
    Err(SqlError::new(
        Code::SyntaxRule,
        format!(
            "[DESIGN] {qn} is temporary: its index is of a method that keeps each session's entries in memory, which {method} does not (RULES.md D49)"
        ),
    ))
}

impl Database {
    /// \[DESIGN\] A diagnostic that counts the entries index `name` holds,
    /// each (key, row) pair once. An engine keeping versions has one per run
    /// of versions with one key a reader may still see (RULES.md D443).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index; the index's errors.
    pub fn index_entries(&self, name: &str) -> Result<usize> {
        let entries = Arc::clone(self.snapshot()?.index_of(name)?).search(&Probe::All, KeyOrder::Ascending);
        entries.into_iter().try_fold(0_usize, |n, entry| entry.map(|_| n.saturating_add(1)))
    }

    /// \[DESIGN\] Everything index `name` holds, for a test to compare, and
    /// each invariant of its structure found broken (RULES.md D1529).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index; the index's errors.
    #[cfg(feature = "test-hooks")]
    pub fn index_contents(&self, name: &str) -> Result<crate::index::Contents> {
        Arc::clone(self.snapshot()?.index_of(name)?).contents()
    }

    /// \[DESIGN\] Each entry of index `name` whose vector is not its row's
    /// vector now as the index would keep it, read back of its code under
    /// the index's own codebook, for a test to check what recovery left
    /// (RULES.md D1584). Each names the row, what the index holds, and what
    /// it would keep. None if every entry agrees, or if the index says
    /// nothing of how it keeps a vector.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index; the index's and its table's
    /// errors.
    #[cfg(feature = "test-hooks")]
    pub fn index_kept_apart(&self, name: &str) -> Result<Vec<String>> {
        let st = self.snapshot()?;
        let index = Arc::clone(st.index_of(name)?);
        let ix = st.catalog.index(name).ok_or_else(|| api("[DESIGN] an index has no definition"))?;
        let (storage, mut near) = (st.storage_of(&ix.table)?, crate::storage::Near::default());
        let mut apart = Vec::new();
        for line in Arc::clone(&index).contents()?.entries {
            let Some((row, held)) = line.split_once(' ') else { continue };
            let id = row.parse::<u64>().map_err(|_| api("[DESIGN] a vector entry names no row"))?;
            let Some(now) = storage.get_near(NO_TRANSACTION, id, None, &mut near)? else {
                apart.push(format!("{id}: held {held}, of no row"));
                continue;
            };
            let Some(key) = ix.entry_of(&now) else { continue };
            let Some(kept) = index.kept_vector(&key)? else { return Ok(Vec::new()) };
            let words: Vec<String> = kept.iter().map(|x| format!("{:08x}", x.to_bits())).collect();
            let words = words.join(" ");
            if words != held {
                apart.push(format!("{id}: held {held}, kept {words}"));
            }
        }
        apart.extend(index.codes_apart()?);
        Ok(apart)
    }

    /// \[DESIGN\] The sequence and fingerprint that stamp index `name`'s
    /// graph, for a test to compare among the members of a group (RULES.md
    /// D1584).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index.
    #[cfg(feature = "test-hooks")]
    pub fn index_stamp(&self, name: &str) -> Result<(Option<u64>, Option<u64>)> {
        let index = Arc::clone(self.snapshot()?.index_of(name)?);
        Ok((index.structure_seq(), index.fingerprint()))
    }

    /// \[DESIGN\] Makes index `name`'s fingerprint differ by `by` from
    /// now on, for a test of a member whose copy is not the one that cut
    /// (RULES.md D1584).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index.
    #[cfg(feature = "test-hooks")]
    pub fn skew_index_fingerprint(&self, name: &str, by: u64) -> Result<()> {
        self.snapshot()?.index_of(name)?.skew_fingerprint(by);
        Ok(())
    }

    /// \[EXTENSION\] A diagnostic, as `index_entries` is (RULES.md D106). It
    /// gives the rows that index `name`, an XML index, gives for `lookup`,
    /// each once, as its table holds them now of the transactions
    /// committed. They are candidates, which a caller checks again
    /// (`XmlLookup::matches`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index, or it answers no XML
    /// lookup; the index's and the table's errors.
    pub fn xml_candidates(&self, name: &str, lookup: &XmlLookup) -> Result<Vec<Row>> {
        let st = self.snapshot()?;
        let table = st.catalog.index(name).map(|ix| ix.table.clone()).ok_or_else(|| api(format!("[EXTENSION] no index {name}")))?;
        let found = Arc::clone(st.index_of(name)?).xml().map(|x| x.xml_rows(lookup));
        let rows = found.ok_or_else(|| api(format!("[EXTENSION] the index {name} answers no XML lookup (RULES.md D106)")))?;
        let storage = st.storage_of(&table)?;
        rows.filter_map(|row| row.and_then(|id| storage.get(NO_TRANSACTION, id)).transpose()).collect()
    }

    /// \[EXTENSION\] Create a secondary index named `name` on `columns` of
    /// `table` ("AUTH.TABLE"), with the index method `method`, while
    /// transactions go on reading and writing the table (see the module's
    /// documentation). A transaction that wrote the table before is refused
    /// (SQLCODE -911) at its next statement or its commit, to run again.
    ///
    /// # Errors
    ///
    /// SQLCODE -911 if another transaction holds the table's lock
    /// exclusively (for a table whose engine leaves concurrency to the
    /// coordinator, holds it at all) and locking is no-wait; SQLCODE
    /// -910 if the table, a column, the method or the name is wrong; the
    /// table's errors, reading its rows.
    pub fn create_index(&self, name: &str, table: &str, columns: &[&str], method: &str) -> Result<()> {
        let columns = columns.iter().map(|c| (*c).to_owned()).collect();
        let (table, method) = (qualified_name(table)?, method.to_owned());
        let spec = IndexSpec { name: name.to_owned(), table, columns, method, options: Vec::new(), nulls: false, expressions: Vec::new() };
        self.noted(self.make_index(&spec))
    }

    /// `create_index`'s work, and CREATE INDEX's (`db/index_statements.rs`).
    pub(super) fn make_index(&self, spec: &IndexSpec) -> Result<()> {
        let current = self.snapshot()?;
        // [DESIGN] RULES.md D2940. A database held refuses an index of a
        // persistent table before it is built.
        if current.catalog.table(&spec.table).is_none_or(|t| t.temporary.is_none()) {
            current.tx.taking_changes()?;
        }
        // [EXTENSION] An index of a partitioned table is a template (RULES.md D158).
        let partitioned = current.catalog.partitioning().is_partitioned(&spec.table);
        drop(current);
        if partitioned {
            return self.make_template(spec);
        }
        self.build_index(spec, &|st, tx| {
            st.log_definition(Some(tx), spec.change())?;
            st.log_built(&spec.table);
            // [DESIGN] RULES.md D1584. Its structure is logged after it.
            st.link_built(&spec.name)
        })
    }

    /// Builds the index `spec` describes, as the module's documentation
    /// says. Once it is built, `ready` makes the last change with the gate
    /// open, which logs it or puts it in another's place. If `ready` fails,
    /// the index is taken out.
    pub(in crate::db) fn build_index(&self, spec: &IndexSpec, ready: &dyn Fn(&mut State, &Txn) -> Result<()>) -> Result<()> {
        let (name, qn) = (spec.name.as_str(), &spec.table);
        let current = self.snapshot()?;
        // [ISO/IEC 9075:1992 §4.9] An index of a temporary table is only
        // defined here. Each session's instance makes its entries in memory,
        // of its own rows, once no transaction has them open
        // (`db/temporary/storage.rs`).
        if current.catalog.table(qn).is_some_and(|t| t.temporary.is_some()) {
            temporary_method(&current, qn, &spec.method)?;
            return self.create_index_locked(spec, ready);
        }
        if current.capabilities(qn)?.concurrency == Concurrency::Coordinator {
            return self.create_index_locked(spec, ready);
        }
        // The lock is shared with the table's writers, but not with a
        // transaction dropping or changing the table (`db/ddl.rs`). It is
        // taken before the gate is shut, so a wait for it never holds the
        // gate. A build of the index rebuild job yields to such a
        // transaction (RULES.md D4288).
        let holder = current.begin();
        let _yields = current.tx.yielding(holder.id, super::fill::yields());
        current.acquire(&holder, qn, LockMode::Shared)?;
        // [DESIGN] The fill counts every version it finds, so the table is
        // first collected as far as the horizon lets. A fill of a quiet
        // table then finds no garbage a batch left (RULES.md D920).
        current.gc_waiting(std::iter::once(qn));
        // Step 1 publishes it with the gate shut and takes the build's snapshot.
        let shut = current.tx.gate.shut();
        let tx = current.begin();
        let defined = self.change(|st| {
            let (index, ix, _) = st.define_index(spec)?;
            st.building.insert(name.to_owned());
            Ok((index, ix, Building::begin(st, qn)?))
        });
        drop(shut);
        let (index, ix, building) = defined?;
        #[cfg(feature = "test-hooks")]
        super::linked::defined_hook(name);
        // Step 2 fills it.
        let filled = self.snapshot().and_then(|st| st.fill_index(&index, &ix, tx.snapshot()));
        // Step 3 makes it ready, or takes it out.
        let done = match filled.and_then(|()| {
            self.change(|st| {
                st.building.remove(name);
                ready(st, &tx)
            })
        }) {
            Ok(()) => Ok(()),
            Err(e) => {
                // [DESIGN] An index taken out was not built (RULES.md D1526).
                self.tell_built(false);
                self.change(|st| {
                    st.forget_index(name);
                    Ok(())
                })
                .and(Err(e))
            }
        };
        drop(building);
        drop(holder);
        done
    }

    /// \[EXTENSION\] Drop the index named `name`. It takes the table's
    /// exclusive lock, so it waits for the transactions writing its table,
    /// or under `LockWait::NoWait` is refused by them. None of them can then
    /// have a change of the index to undo. Readers of earlier snapshots go
    /// on reading it, and its storage is released when they are done.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index, it enforces a UNIQUE
    /// constraint, or it is being built. SQLCODE -911 if another
    /// transaction holds its table's lock and locking is no-wait, or waiting
    /// would deadlock.
    pub fn drop_index(&self, name: &str) -> Result<()> {
        let current = self.snapshot()?;
        if let Some((table, _)) = current.template(name).filter(|_| current.catalog.index(name).is_none()) {
            return self.drop_template_index((&table, name));
        }
        let table = current.catalog.index(name).map(|ix| ix.table.clone()).ok_or_else(|| api(format!("[EXTENSION] no index {name}")))?;
        let tx = current.begin();
        current.acquire(&tx, &table, LockMode::Exclusive)?;
        let _gate = current.tx.gate.enter();
        self.change(|st| {
            st.drop_index(name)?;
            st.log_definition(Some(&tx), Change::DropIndex { name: name.into() })
        })
    }

    /// Creates an index under the table's exclusive lock, held by a
    /// transaction of its own, so no open transaction has an uncommitted
    /// change to it. It serves a temporary table, and an engine leaving
    /// concurrency to the coordinator, whose tables keep no versions.
    fn create_index_locked(&self, spec: &IndexSpec, ready: &dyn Fn(&mut State, &Txn) -> Result<()>) -> Result<()> {
        // The table's lock is shared by every snapshot, so this one's holds
        // it while the new snapshot is published; dropping the transaction
        // afterwards releases it.
        let current = self.snapshot()?;
        let tx = current.begin();
        current.acquire(&tx, &spec.table, LockMode::Exclusive)?;
        let _gate = current.tx.gate.enter();
        self.change(|st| {
            st.create_index(spec)?;
            ready(st, &tx)
        })
    }

    /// \[EXTENSION\] Sets the options of index `name` that `given` gives, a
    /// value or none for its default again (RULES.md D41), the change
    /// logged. If only options that change in place change, the index is
    /// told (`Index::reconfigure`) as the change is published. If one fixed
    /// when the index is made changes, the index is built again with them,
    /// while transactions go on writing its table, as CREATE INDEX builds
    /// one. Readers go on reading the old until the new takes its place
    /// and name.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such index. SQLCODE -103 for an option
    /// not declared, or a value not of its kind. As `create_index`, building
    /// it.
    pub(super) fn alter_index(&self, name: &str, given: &[(String, Option<Value>)]) -> Result<()> {
        self.altered_index(name, given, false)
    }

    /// \[EXTENSION\] As `alter_index`, the index built again whatever
    /// changes, of `rebuilt` (ALTER INDEX REBUILD, vector_standard
    /// §10.6).
    ///
    /// # Errors
    ///
    /// As `alter_index`.
    pub(super) fn altered_index(&self, name: &str, given: &[(String, Option<Value>)], rebuilt: bool) -> Result<()> {
        let current = self.snapshot()?;
        if let Some((table, _)) = current.template(name).filter(|_| current.catalog.index(name).is_none()) {
            return self.alter_template((&table, name), given, rebuilt);
        }
        let ix = current.catalog.index(name).cloned().ok_or_else(|| api(format!("[EXTENSION] no index {name}")))?;
        let declared = current.index_options_of(&ix.method);
        let mut options = ix.options.clone();
        for (option, value) in given {
            options = chosen(&ix.method, (&declared, &options), (option, value.as_ref()))?;
        }
        let change = Change::AlterIndex { name: name.to_owned(), options: options.clone() };
        if rebuilt || needs_rebuild(&declared, &ix.options, &options) {
            let built = format!("{name} (rebuilt)");
            if current.catalog.index(&built).is_some() {
                return fail(Code::Api, format!("[EXTENSION] index {name} is built again as {built}, the name of another index"));
            }
            let table = current.catalog.table(&ix.table).ok_or_else(|| api(format!("[EXTENSION] no table {}", ix.table)))?;
            let columns = ix.columns.iter().filter_map(|&c| table.columns.get(c)).map(|c| c.name.clone()).collect();
            let (method, expressions) = (ix.method.clone(), ix.texts());
            let spec = IndexSpec { name: built.clone(), table: ix.table.clone(), columns, method, options, nulls: ix.nulls, expressions };
            return self.build_index(&spec, &|st, tx| {
                st.swap_index((&built, name))?;
                st.log_definition(Some(tx), change.clone())?;
                st.log_built(&ix.table);
                st.link_built(name)
            });
        }
        let tx = current.begin();
        current.acquire(&tx, &ix.table, LockMode::Exclusive)?;
        let _gate = current.tx.gate.enter();
        self.change(|st| {
            st.set_index_options(name, options.clone())?;
            st.log_definition(Some(&tx), change.clone())
        })
    }
}

// Unit tests of an index built again that cannot take its place (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
