//! \[DESIGN\] What a database admits of the changes its sessions ask for, as
//! its operator bounds them (RULES.md D1480 to D1482).
//!
//! While DATABASE.READ_ONLY is ON, or the node's DATABASE.HOLD is
//! READ_ONLY or REFUSED, every change a session asks for is refused
//! (SQLSTATE 25006), the hold named before the owner's switch (RULES.md
//! D2485). That is a change of a persistent table's rows,
//! any SQL-schema statement, grants and revocations among them, an index's
//! statement, a user's, a value drawn from a sequence generator, and the
//! commit of a transaction that logged a change before the switch was
//! turned on. The operator's statements of the database itself still run,
//! SET DATABASE, so the switch is turned off again, ALTER DATABASE, BACKUP
//! DATABASE, CREATE RESTORE POINT, RESCAN BACKUP TARGET, CREATE and DROP
//! DATABASE COPY, whose copy is a database of its own, and an index's
//! merge of its delta, load and unload. So do reads, a
//! session's own settings, a temporary table's rows, and every checkpoint,
//! collection of garbage, maintenance pass, sync and archiving of the log,
//! as none is a session's change.
//!
//! STORAGE.MAX_BYTES admits a change while the room it leaves allows
//! (`files/room.rs`). A statement that may add to what the files hold is
//! refused as it begins if there is no room, and its transaction is noted
//! growing, so each run of its records written before its commit, and the
//! commit, are admitted for the bytes they write (`txn/pending.rs`). A
//! DELETE, TRUNCATE TABLE and a DROP are not refused, as they free room
//! once a checkpoint has taken them, and their transaction is not noted
//! growing by them. The operator's statements are not refused either.
//!
//! A database its replica holds, following or deposed, or one that stopped
//! taking changes, refuses each change but the operator's here too, as it
//! begins and before it touches storage (RULES.md D2940).

use super::{Database, Session, State};
use crate::ast::{IndexMaintenance, IndexStatement, SqlStatement, UserStatement};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::settings::{DATABASE_HOLD, DATABASE_READ_ONLY, OFF};
use crate::txn::Txn;

/// What a change does to the room its database's files take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    /// It may write more than it frees, as an INSERT, an UPDATE or a
    /// definition made.
    Adds,
    /// It frees room once a checkpoint has taken it, as a DELETE, TRUNCATE
    /// TABLE or a DROP does.
    Frees,
    /// The operator's, of the database itself, which neither bound refuses.
    Operates,
}

impl Change {
    /// What `stmt`, a statement that changes the database, does.
    pub(super) fn of(stmt: &SqlStatement) -> Change {
        match stmt {
            SqlStatement::DeleteSearched { .. }
            | SqlStatement::DeletePositioned { .. }
            | SqlStatement::Truncate { .. }
            | SqlStatement::Drop { .. } => Change::Frees,
            SqlStatement::SetDatabase { .. } | SqlStatement::Served(_) => Change::Operates,
            SqlStatement::Index(index) => Change::of_index(index),
            SqlStatement::User(user) => Change::of_user(user),
            SqlStatement::Insert(_)
            | SqlStatement::Merge(_)
            | SqlStatement::UpdateSearched { .. }
            | SqlStatement::UpdatePositioned { .. }
            | SqlStatement::AlterTable { .. }
            | SqlStatement::Schema { .. }
            | SqlStatement::Dynamic(_)
            | SqlStatement::Open(_)
            | SqlStatement::Fetch { .. }
            | SqlStatement::Close(_)
            | SqlStatement::Select { .. }
            | SqlStatement::Commit
            | SqlStatement::Rollback
            | SqlStatement::Savepoint(_)
            | SqlStatement::SetConstraints { .. }
            | SqlStatement::SetTransaction(_)
            | SqlStatement::SetSchema(_)
            | SqlStatement::SetCollation(_)
            | SqlStatement::SetTransformGroup(_)
            | SqlStatement::SetCatalog(_)
            | SqlStatement::SetTimeZone(_)
            | SqlStatement::Locator { .. }
            | SqlStatement::SetSessionAuthorization(_)
            | SqlStatement::SetRole(_)
            | SqlStatement::Connection(_)
            | SqlStatement::SetSetting { .. }
            | SqlStatement::GetDiagnostics(_)
            | SqlStatement::Execute(_)
            | SqlStatement::ExecuteGql(_)
            | SqlStatement::Return(_)
            | SqlStatement::Call(_)
            | SqlStatement::Control(_)
            | SqlStatement::Signal(_)
            | SqlStatement::DeclareTable(_) => Change::Adds,
        }
    }

    /// What `index`'s statement does. A rebuild writes the index whole
    /// again and may change its options, so it adds. A merge of its delta,
    /// a load and an unload are maintenance, which neither bound refuses.
    fn of_index(index: &IndexStatement) -> Change {
        match index {
            IndexStatement::Drop { .. } => Change::Frees,
            IndexStatement::Maintain { action, .. } => match action {
                IndexMaintenance::Rebuild(_) => Change::Adds,
                IndexMaintenance::MergeDelta | IndexMaintenance::Load | IndexMaintenance::Unload => Change::Operates,
            },
            IndexStatement::Create { .. }
            | IndexStatement::Adjacency(_)
            | IndexStatement::Labels(_)
            | IndexStatement::Reachability(_)
            | IndexStatement::Alter { .. } => Change::Adds,
        }
    }

    /// What `user`'s statement does. The database's own are the operator's.
    fn of_user(user: &UserStatement) -> Change {
        match user {
            UserStatement::Drop { .. } => Change::Frees,
            UserStatement::Create { .. }
            | UserStatement::Alter { .. }
            | UserStatement::Properties { .. }
            | UserStatement::Cutoff { .. }
            | UserStatement::SignIn { .. }
            | UserStatement::RoleCreator { .. }
            | UserStatement::Protected { .. }
            | UserStatement::StatementLog { .. } => Change::Adds,
            UserStatement::Owner { .. }
            | UserStatement::Members { .. }
            | UserStatement::Primary { .. }
            | UserStatement::Backup { .. }
            | UserStatement::RestorePoint { .. }
            | UserStatement::Rescan { .. }
            | UserStatement::CreateCopy { .. }
            | UserStatement::DropCopy { .. }
            | UserStatement::RestoreRange { .. }
            | UserStatement::HandRange { .. } => Change::Operates,
        }
    }
}

/// \[DESIGN\] The refusal of a change while DATABASE.READ_ONLY is ON, with
/// the SQLSTATE of a change in a read-only transaction [ISO/IEC 9075-2:2023
/// §14.10 GR1] (RULES.md D1481).
fn read_only() -> SqlError {
    SqlError::new(
        Code::TransactionState,
        "[DESIGN] RULES.md D1481: the database is read only, as DATABASE.READ_ONLY is ON, so it takes no change",
    )
    .with_state(SqlState::READ_ONLY_TRANSACTION)
}

/// \[DESIGN\] The refusal of a change while the node's DATABASE.HOLD holds
/// the database, `hold` its word, of the same SQLSTATE. It names the node's
/// setting, so the owner knows its own switch cannot lift it (RULES.md
/// D2485).
fn held(hold: &str) -> SqlError {
    let msg = format!(
        "[DESIGN] RULES.md D2485: the database is read only, as its node's operator set DATABASE.HOLD to {hold}, so it takes no change whatever DATABASE.READ_ONLY says"
    );
    SqlError::new(Code::TransactionState, msg).with_state(SqlState::READ_ONLY_TRANSACTION)
}

impl State {
    /// \[DESIGN\] Whether DATABASE.READ_ONLY is ON, or the node's
    /// DATABASE.HOLD holds the database (RULES.md D1481, D2485).
    pub(crate) fn is_read_only(&self) -> bool {
        self.settings.is_on(DATABASE_READ_ONLY) || self.hold().is_some()
    }

    /// \[DESIGN\] The word of the node's DATABASE.HOLD, READ_ONLY or
    /// REFUSED, if it holds the database (RULES.md D2485).
    pub(crate) fn hold(&self) -> Option<&str> {
        Some(self.settings.word(DATABASE_HOLD)).filter(|w| *w != OFF)
    }

    /// \[DESIGN\] The refusal of a change, naming the node's DATABASE.HOLD
    /// if it holds the database, which goes before the owner's switch
    /// (RULES.md D2485).
    fn refused_change(&self) -> SqlError {
        self.hold().map_or_else(read_only, held)
    }

    /// \[DESIGN\] Refuses a change while DATABASE.READ_ONLY is ON or the
    /// node's DATABASE.HOLD holds the database (RULES.md D1481, D2485).
    ///
    /// # Errors
    ///
    /// SQLCODE -917, SQLSTATE 25006, while it is.
    pub(crate) fn not_read_only(&self) -> Result<()> {
        if self.is_read_only() { Err(self.refused_change()) } else { Ok(()) }
    }

    /// \[DESIGN\] Admits `change` as it begins, as DATABASE.READ_ONLY and
    /// STORAGE.MAX_BYTES allow (RULES.md D1481, D1482). A database held by
    /// its replica, or stopped, refuses it then too, before it touches
    /// storage (RULES.md D2940).
    ///
    /// # Errors
    ///
    /// SQLCODE -917, SQLSTATE 25006, while the database is read only, and
    /// as `Transactions::taking_changes` while it is held or stopped, of any
    /// change but the operator's. SQLCODE -918, SQLSTATE 53100, of one that
    /// adds, if its files have no room.
    fn may_change(&self, change: Change) -> Result<()> {
        match change {
            Change::Operates => Ok(()),
            Change::Frees => self.not_read_only().and_then(|()| self.tx.taking_changes()),
            Change::Adds => self.not_read_only().and_then(|()| self.tx.taking_changes()).and_then(|()| self.files.admit_bytes(0)),
        }
    }

    /// \[DESIGN\] Admits the commit of `tx` (RULES.md D1481, D1482). One
    /// that logged a change is refused while the database is read only.
    /// One noted growing is admitted for the records it still holds.
    ///
    /// # Errors
    ///
    /// SQLCODE -917, SQLSTATE 25006, or SQLCODE -918, SQLSTATE 53100, as
    /// `may_change`. The caller then rolls the transaction back. Whether
    /// it logged is asked first, as the commit of one that only read asks
    /// no setting (RULES.md D3712).
    pub(super) fn commit_admitted(&self, tx: &Txn) -> Result<()> {
        if tx.logged() && self.is_read_only() {
            return Err(self.refused_change());
        }
        tx.growing_bytes().map_or(Ok(()), |bytes| self.files.admit_bytes(bytes))
    }

    /// \[DESIGN\] Admits `bytes` that `tx` is about to write to a table's
    /// files before its record is held, with what it holds, as a batch of
    /// rows, a column's records or a chunk of a large object are (RULES.md
    /// D1482). A transaction not noted growing is admitted at once.
    ///
    /// # Errors
    ///
    /// SQLCODE -918, SQLSTATE 53100, as `may_change`.
    pub(crate) fn admit_written(&self, tx: &Txn, bytes: u64) -> Result<()> {
        tx.growing_bytes().map_or(Ok(()), |held| self.files.admit_bytes(held.saturating_add(bytes)))
    }
}

impl Session {
    /// \[DESIGN\] Admits `stmt`, a statement that changes the database, as
    /// its operator's bounds allow (RULES.md D1481, D1482). One that adds
    /// to what its files hold marks the session's transaction growing.
    ///
    /// # Errors
    ///
    /// As `State::may_change`.
    pub(super) fn admitted(&self, st: &State, stmt: &SqlStatement) -> Result<()> {
        let change = Change::of(stmt);
        st.may_change(change)?;
        if change == Change::Adds
            && let Some(tx) = self.inner.borrow().tx.as_ref()
        {
            tx.mark_growing();
        }
        Ok(())
    }

    /// The checks of `stmt`, an index's or a user's statement, as it
    /// begins. It is refused in a READ ONLY transaction (`may_define`), and
    /// admitted as the operator's bounds allow (`admitted`).
    ///
    /// # Errors
    ///
    /// As `may_define` and `admitted`.
    pub(super) fn may_alter(&self, st: &State, stmt: &SqlStatement) -> Result<()> {
        self.may_define()?;
        self.admitted(st, stmt)
    }
}

impl Database {
    /// \[DESIGN\] The bytes its files hold on disk now (RULES.md D1480, D1484),
    /// counted as they change and by one walk of its directory as it
    /// opens. STORAGE.MAX_BYTES is judged against it. It is none of a
    /// database opened from no directory.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn bytes_on_disk(&self) -> Result<u64> {
        Ok(self.snapshot()?.files.bytes_on_disk())
    }
}
