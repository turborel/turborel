//! \[DESIGN\] Maintenance is the work an engine or an index leaves for
//! later, so no transaction's end, and no plan, waits for it (RULES.md
//! D31). The row store gathers a table's statistics and sums up its zones.
//! The column store freezes rows into groups, writes groups again, and
//! takes out the entries of rows frozen. An opened index counts its keys
//! (`Index::maintain`, RULES.md D35).
//!
//! As a transaction's end collects a table's garbage (`txn/end.rs`), it
//! notes the table if its engine has maintenance due
//! (`TableStorage::maintenance_due`). Planning notes a table likewise when
//! the statistics or index key counts it asked for are due
//! (`State::statistics`, `State::distinct_keys`). The session ending the
//! transaction then asks for the database's maintenance job, which the
//! thread manager runs as JOBS.POLICY says (`db/background.rs`, RULES.md
//! D55). The job has each table noted, then each of its indexes, do some
//! of its work (`TableStorage::maintain`, `Index::maintain`). It goes round
//! again at once while any did some. It looks again a second later at a
//! table still due that did none, because a freeze may be waiting out
//! COLUMNSTORE.FREEZE_DELAY. Until the job takes the tables noted, or
//! while it waits out that second, no end asks for it again (RULES.md
//! D2810). `Database::maintain` does every table's work now, until none
//! does more. As the database opens, each table with
//! maintenance due is noted (`State::note_due_maintenance`). The zones of
//! a table opened are due to the job only once one is asked for, so a
//! table nothing reads is not noted for them (RULES.md D1212).
//! `Database::maintain` sums them up whether asked or not.
//!
//! The job first collects the garbage of every table awaiting collection
//! (`State::collect_awaiting`, RULES.md D920). A transaction's end collects
//! a table only once a batch of garbage is long due (RULES.md D925). One
//! that leaves a table awaiting asks for the job a second later, so the
//! garbage of a table gone quiet waits no longer than that. A run of the
//! job for maintenance noted, before the second is up, makes no pass.
//! `Database::maintain` collects them at once.
//!
//! One table's work is done at a time, under the gate, so a checkpoint
//! waits for it (`db/checkpoint.rs`), and none while the table's
//! collection is held back, or its definition is newer than the state
//! looking at it. A failure leaves the work for a later call, and is
//! told (`Event::Thread`).

use std::sync::Arc;
use std::time::Duration;

use super::background::AGAIN;
use super::{Database, State};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::index::Index;
use crate::storage::TableStorage;
use crate::threads::JobPolicy;

impl Database {
    /// \[DESIGN\] Does now the maintenance due of every table, until none
    /// can do more now, as `db/maintenance.rs` says. A freeze not yet due,
    /// as COLUMNSTORE.FREEZE_DELAY says, still waits. Rows read by a
    /// transaction still open are not frozen until it ends.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or if this is called from
    /// within maintenance, as by a plug-in calling back. The error of an
    /// engine's maintenance.
    pub fn maintain(&self) -> Result<()> {
        let st = self.snapshot()?;
        let tables: Vec<QualifiedName> = st.catalog.tables().iter().map(|t| t.name.clone()).collect();
        let _turn = self.background().maintenance_turn.take("maintenance")?;
        st.collect_awaiting();
        while st.maintain_round(&tables, true)? {}
        Ok(())
    }

    /// Asks for the maintenance job if a table has maintenance due and the
    /// job was not asked for since it last took the tables noted (RULES.md
    /// D2810). It asks for it a second from now if a table awaits collection and the job's
    /// pass has not been asked for since its last (RULES.md D920).
    pub(super) fn maintain_if_due(&self) {
        if let Ok(st) = self.snapshot() {
            self.maintain_due(&st);
        }
    }

    /// \[DESIGN\] `maintain_if_due`, of `st`, the snapshot of the call whose
    /// transaction just ended. Every statement's end asks, so it takes no
    /// snapshot of the database's own, whose lock and count every session
    /// writes (RULES.md D3713). The coordinator it asks is the one every
    /// snapshot of the database shares.
    pub(super) fn maintain_if_due_in(&self, st: &State) {
        if self.serves(st) {
            self.maintain_due(st);
        }
    }

    /// What `maintain_if_due` asks, of the coordinator of `st`.
    fn maintain_due(&self, st: &State) {
        // The pass is asked for first, because a run for the maintenance
        // noted makes no pass before its second is up.
        if st.tx.ask_pass() {
            self.request_maintenance_after(AGAIN);
        }
        // [DESIGN] A batch due asks for the job at once (RULES.md D925).
        let soon = st.tx.take_pass_soon();
        if soon || st.tx.ask_maintenance() {
            self.request_maintenance();
        }
    }
}

/// The maintenance job's work, a round of the tables noted. It runs again
/// at once if one did some, and a second later if one is still due.
///
/// # Errors
///
/// SQLCODE -910 if the database is closed, or if this is called from within
/// maintenance. The error of an engine's maintenance, with the tables still
/// due noted again.
pub(super) fn maintained(db: &Database) -> Result<Option<Duration>> {
    let st = db.snapshot()?;
    let _turn = db.background().maintenance_turn.take("maintenance")?;
    // Tables are collected first, because a table collected may be noted
    // for maintenance. The pass waits out its second on the job's thread.
    // A program that runs what is due itself has it made at once (RULES.md
    // D920).
    let wait = if db.job_policy() == JobPolicy::Automatic { AGAIN } else { Duration::ZERO };
    let pass = st.tx.pass_wait(wait);
    if pass == Some(Duration::ZERO) {
        st.collect_awaiting();
    }
    // [DESIGN] A read made maintenance wanted, which no end of a transaction
    // notes, so each table with some due is noted (RULES.md D1212).
    if st.work.maintenance().take() {
        st.note_due_maintenance();
    }
    let tables: Vec<QualifiedName> = st.tx.take_maintenance().into_iter().collect();
    let worked = st.maintain_round(&tables, false)?;
    if worked {
        return Ok(Some(Duration::ZERO));
    }
    // Looked at again once the pass's second is up, or a second later for
    // a table still due, whichever comes first.
    let again = st.tx.maintenance_due().then_some(AGAIN);
    // [DESIGN] RULES.md D2810. No table noted could do work now, so the
    // job looks again a second later, and the ends meanwhile do not ask.
    if again.is_some() && db.job_policy() == JobPolicy::Automatic {
        st.tx.maintenance_looks_again();
    }
    Ok([pass.filter(|due| !due.is_zero()), again].into_iter().flatten().min())
}

impl State {
    /// Notes each table with maintenance due, it or an index of it.
    pub(super) fn note_due_maintenance(&self) {
        for table in self.catalog.tables() {
            let Ok(storage) = self.storage_of(&table.name) else { continue };
            if storage.maintenance_due() || self.named_indexes_of(&table.name).iter().any(|(_, ix)| ix.maintenance_due()) {
                self.tx.note_maintenance(&table.name);
            }
        }
    }

    /// Has each of `tables` do some of its maintenance, `now` if asked to
    /// (`TableStorage::maintain`), and notes again those still due. It says
    /// whether any did some.
    fn maintain_round(&self, tables: &[QualifiedName], now: bool) -> Result<bool> {
        let (mut worked, mut failed) = (false, None);
        for table in tables {
            let Ok(storage) = self.storage_of(table) else { continue };
            // Its indexes, found once for the pass, as each step asks.
            let indexes = self.named_indexes_of(table);
            match self.maintain_table(table, storage, &indexes, now) {
                Ok(did) => worked |= did,
                Err(e) => failed = failed.or(Some(e)),
            }
            if storage.maintenance_due() || indexes.iter().any(|(_, ix)| ix.maintenance_due()) {
                self.tx.note_maintenance(table);
            }
        }
        failed.map_or(Ok(worked), Err)
    }

    /// Has `table`, of `storage`, and then each of its `indexes`, do some
    /// of its maintenance, under the gate. It says whether one did some. An
    /// index's failure leaves the others' work done.
    fn maintain_table(
        &self,
        table: &QualifiedName,
        storage: &Arc<dyn TableStorage>,
        indexes: &[(&str, &Arc<dyn Index>)],
        now: bool,
    ) -> Result<bool> {
        let _gate = self.tx.gate.enter();
        let lock = self.lock_of(table)?;
        if lock.collection_held() || lock.changed_after(self.generation) {
            return Ok(false);
        }
        let logged = indexes.iter().any(|(_, index)| index.logs_structure());
        let from = self.log.as_ref().filter(|_| logged).map(|log| log.end());
        let passes = storage.statistics_passes();
        let mut worked = storage.maintain(self.tx.horizon(), now)?;
        if worked {
            // The lock stamps when the table was last compacted (RULES.md D522).
            lock.stamp(self.clock.now(), true);
        }
        // The lock stamps when its statistics were last gathered (RULES.md D991).
        lock.gathered((storage.statistics_passes() != passes).then(|| self.clock.now()));
        let mut failed = None;
        for (_, index) in indexes {
            match index.maintain() {
                Ok(did) => worked |= did,
                Err(e) => failed = failed.or(Some(e)),
            }
        }
        // [DESIGN] RULES.md D1584. What collection and maintenance changed
        // of a graph's links, synced, as no commit follows it.
        if let Some((log, from)) = self.log.as_ref().zip(from)
            && let Err(e) = self.sync_linked(&**log, from)
        {
            failed = failed.or(Some(e));
        }
        // [DESIGN] RULES.md D1580. What an index trained, logged under the
        // gate, so no checkpoint holds it before the log does.
        if let Err(e) = self.log_trained_in(indexes) {
            failed = failed.or(Some(e));
        }
        failed.map_or(Ok(worked), Err)
    }
}
