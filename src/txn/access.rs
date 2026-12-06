//! Transactional operations on the database state. Every change to stored
//! rows goes through here, so locking, undo and index maintenance happen in
//! one place (`txn/write.rs` for the writes).

use std::sync::Arc;

use super::locks::acquire_lock;
use super::writing::Writing;
use super::{Concurrency, Joined, LockMode, Policy, Reading, TableLock, TxCapabilities, Txn, Undo};
use crate::catalog::{MAX_PARTITION_DEPTH, QualifiedName};
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::storage::TableStorage;

impl State {
    /// What the engine of `table` does for transactions.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the table has no storage.
    pub(crate) fn capabilities(&self, table: &QualifiedName) -> Result<TxCapabilities> {
        Ok(self.storage_of(table)?.capabilities())
    }

    /// Refuses, under the `Strict` policy, an engine of `table` whose
    /// isolation is not serializable.
    fn check_isolation(&self, table: &QualifiedName, caps: TxCapabilities) -> Result<()> {
        if caps.concurrency == (Concurrency::Engine { serializable: false }) && self.policy() == Policy::Strict {
            return Err(SqlError::new(
                Code::Policy,
                format!(
                    "[X3.135-1986 §4.16] requires serializable execution; the engine of {table} does not provide \
                     it, and the transaction policy is Strict"
                ),
            ));
        }
        Ok(())
    }

    /// The damaged tables, sorted by name.
    pub fn damaged_tables(&self) -> Vec<QualifiedName> {
        // A table dropped is no longer damaged, though its lock may stay.
        let mut tables: Vec<QualifiedName> =
            self.locks.iter().filter(|(t, lk)| lk.is_damaged() && self.catalog.table(t).is_some()).map(|(t, _)| t.clone()).collect();
        tables.sort_by_key(ToString::to_string);
        tables
    }

    /// Refuses any use of a damaged table (RULES.md D19).
    fn check_damaged(table: &QualifiedName, lock: &TableLock) -> Result<()> {
        if lock.is_damaged() {
            return Err(SqlError::new(Code::Damaged, format!("[DESIGN] {table} is damaged: a change to it could not be undone")));
        }
        Ok(())
    }

    /// Takes a shared lock before reading a table, so the execution is
    /// serializable [X3.135-1986 §4.16].
    pub(crate) fn read_lock(&self, tx: &Txn, table: &QualifiedName) -> Result<()> {
        self.read_lock_of(tx, (table, u64::MAX))
    }

    /// As `read_lock`, for a reader of the columns of `needed` alone, a bit a
    /// column (`LogicalPlan::columns_read`). The increments it reserved on
    /// them are applied first, as for any reader of the table (RULES.md
    /// D452).
    pub(crate) fn read_lock_of(&self, tx: &Txn, (table, needed): (&QualifiedName, u64)) -> Result<()> {
        let lock = self.reserved_read(tx, table, needed)?;
        self.lock_to_read(tx, (table, lock), LockMode::Shared)
    }

    /// Takes an update lock (`LockMode::Update`) before reading a table to
    /// write the rows read.
    pub(crate) fn update_lock(&self, tx: &Txn, table: &QualifiedName) -> Result<()> {
        let lock = self.reserved_read(tx, table, u64::MAX)?;
        self.lock_to_read(tx, (table, lock), LockMode::Update)
    }

    /// \[DESIGN\] Applies the increments `tx` reserved on any column of
    /// `needed` of `table`, before it reads them. So it reads its own sums
    /// (RULES.md D452). It gives the table's lock, if it has one, which the
    /// read then takes without looking it up again (RULES.md D3710).
    fn reserved_read(&self, tx: &Txn, table: &QualifiedName, needed: u64) -> Result<Option<&Arc<TableLock>>> {
        let Ok(lock) = self.lock_of(table) else { return Ok(None) };
        if lock.escrow.any() && lock.escrow.unfolded(tx.id, needed) {
            self.materialize(tx, table)?;
        }
        Ok(Some(lock))
    }

    /// Takes a lock in `mode` before reading a table, if its engine leaves
    /// concurrency to the coordinator. Otherwise the table joins the
    /// transaction. A partitioned table's partitions are each locked too,
    /// first. The table's lock is `lock`, if it was found already.
    fn lock_to_read(&self, tx: &Txn, (table, lock): (&QualifiedName, Option<&Arc<TableLock>>), mode: LockMode) -> Result<()> {
        self.lock_partitions_to_read(tx, table, (mode, 0))?;
        let lock = match lock {
            Some(lock) => lock,
            None => self.lock_of(table)?,
        };
        self.lock_one_to_read(tx, (table, lock), mode)
    }

    /// `lock_to_read` of `table`, `depth` levels below the table read. Its
    /// partitions are locked first, each before its own.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the tree goes deeper than `MAX_PARTITION_DEPTH`
    /// (RULES.md R-CF-6). Partitioning refuses such a tree, so this guards
    /// only a catalog that broke its rule.
    fn lock_tree_to_read(&self, tx: &Txn, table: &QualifiedName, (mode, depth): (LockMode, usize)) -> Result<()> {
        if depth > MAX_PARTITION_DEPTH {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] the tree of {table} is deeper than {MAX_PARTITION_DEPTH}")));
        }
        self.lock_partitions_to_read(tx, table, (mode, depth))?;
        self.lock_one_to_read(tx, (table, self.lock_of(table)?), mode)
    }

    /// The partitions of `table`, `depth` levels below the table read, each
    /// locked as `lock_tree_to_read` locks it.
    fn lock_partitions_to_read(&self, tx: &Txn, table: &QualifiedName, (mode, depth): (LockMode, usize)) -> Result<()> {
        // [EXTENSION] A partitioned table's rows are read in its partitions (RULES.md D156).
        for child in self.catalog.partitioning().children(table) {
            self.lock_tree_to_read(tx, &child.table, (mode, depth.saturating_add(1)))?;
        }
        Ok(())
    }

    /// The lock of `table` alone, `lock`, taken in `mode`, or the table
    /// joined. Its storage is looked up once, for what its engine does and
    /// for the join (RULES.md D3710).
    fn lock_one_to_read(&self, tx: &Txn, (table, lock): (&QualifiedName, &TableLock), mode: LockMode) -> Result<()> {
        Self::check_damaged(table, lock)?;
        lock.check_generation(table, self.generation_of(table), tx)?;
        let (name, storage) = self.storage_entry(table)?;
        let caps = storage.capabilities();
        self.check_isolation(table, caps)?;
        match caps.concurrency {
            Concurrency::Coordinator => self.acquire(tx, table, mode),
            Concurrency::Engine { .. } => Self::join(tx, (name, storage)),
        }
    }

    /// Makes the table `name` of `storage` a participant of `tx`, beginning
    /// the transaction in its engine, unless it is one already. A table
    /// joins only once its engine has begun the transaction, so commit and
    /// rollback never reach an engine whose begin failed. The transaction's
    /// bookkeeping is not locked across the engine's `begin` (RULES.md
    /// R-ERR-4). The storage is shared with the participant only as it
    /// joins.
    fn join(tx: &Txn, (name, storage): (&Arc<QualifiedName>, &Arc<dyn TableStorage>)) -> Result<()> {
        if tx.state()?.joined.iter().any(|j| j.is(storage)) {
            return Ok(());
        }
        let native = storage.capabilities().undo == Undo::Native;
        Self::begin_in(tx, &Joined { table: Arc::clone(name), storage: Arc::clone(storage) }, native)
    }

    /// Begins `tx` in the engine of `joined`, which then joins it. An engine
    /// that undoes its own changes, `native`, takes a savepoint for each one
    /// the transaction has.
    fn begin_in(tx: &Txn, joined: &Joined, native: bool) -> Result<()> {
        joined.storage.begin(tx.id, tx.snapshot())?;
        if tx.reading != Reading::Serializable {
            joined.storage.read_mode(tx.id, tx.read_mode())?;
        }
        tx.state()?.joined.push(joined.clone());
        if native {
            tx.joined_after_savepoints(joined);
        }
        Ok(())
    }

    /// Checks the policy and takes the lock, the participant and the
    /// savepoint a change to a table needs, before it is made.
    pub(crate) fn prepare_write(&self, tx: &Txn, table: &QualifiedName) -> Result<()> {
        self.prepare_in(tx, &self.writing(table)?)
    }

    /// As `prepare_write`, of the table of `writing`. What only its lock
    /// and its engine's capabilities decide is judged at every write. What
    /// the transaction does the first time it writes the table, or the
    /// first time in a statement, is done only if its bookkeeping does not
    /// show it done (`Txn::prepared`, RULES.md D872).
    pub(crate) fn prepare_in(&self, tx: &Txn, writing: &Writing<'_>) -> Result<()> {
        let (table, lock, caps) = (writing.table(), writing.lock, writing.caps);
        Self::check_damaged(table, lock)?;
        lock.check_generation(table, writing.generation, tx)?;
        self.check_isolation(table, caps)?;
        if caps.undo == Undo::Unsupported && self.policy() == Policy::Strict {
            return Err(SqlError::new(
                Code::Policy,
                format!(
                    "[X3.135-1986 §4.16] requires changes to be cancellable; the engine of {table} cannot cancel \
                     them, and the transaction policy is Strict"
                ),
            ));
        }
        if !lock.changed_after(self.generation) && tx.prepared(writing)? {
            return Ok(());
        }
        self.prepare_first(tx, writing)
    }

    /// What a write of the table of `writing` does in `tx` the first time,
    /// and the first time in a statement. It checks the policy for the
    /// table's persistence, takes its lock, joins its engine, and takes the
    /// statement's savepoint there.
    fn prepare_first(&self, tx: &Txn, writing: &Writing<'_>) -> Result<()> {
        let (table, lock, caps, storage) = (writing.table(), writing.lock, writing.caps, writing.storage);
        self.check_persistence(tx, table, caps.persistence)?;
        tx.state()?.wrote = true;
        // An engine that isolates transactions itself lets its writers share
        // the table's lock with each other, but not with `create_index`, which
        // must see no uncommitted change (`Database::create_index`).
        let mode = if caps.concurrency == Concurrency::Coordinator { LockMode::Exclusive } else { LockMode::Shared };
        acquire_lock(tx, table, lock, mode)?;
        // Holding the lock, the statement may write only if its snapshot
        // knows every index the table has (RULES.md D27).
        if lock.changed_after(self.generation) {
            return Err(SqlError::new(
                Code::Conflict,
                format!("[DESIGN] the definitions of {table} changed after the statement began; run it again"),
            ));
        }
        // An index published from here on dooms the transaction instead.
        tx.wrote_under(table, lock, self.generation)?;
        let native = caps.undo == Undo::Native;
        if writing.joins() && !tx.state()?.joined.iter().any(|j| j.is(storage)) {
            Self::begin_in(tx, &Joined { table: Arc::clone(writing.shared_name()), storage: Arc::clone(storage) }, native)?;
        }
        // Only the transaction's own session touches its bookkeeping, so it
        // is the same before and after the engine's `savepoint`.
        let needs_savepoint = native && !tx.state()?.statement_savepoints.iter().any(|(j, _)| j.is(storage));
        if needs_savepoint {
            let sp = storage.savepoint(tx.id);
            tx.state()?.statement_savepoints.push((Joined { table: Arc::clone(writing.shared_name()), storage: Arc::clone(storage) }, sp));
        }
        Ok(())
    }
}
