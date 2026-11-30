//! \[EXTENSION\] A part asked of a member, from both ends (RULES.md D1512,
//! D1516). The node gathering a part writes what opens it, `asking`. A
//! member serves it, `serve`.

use std::time::Duration;

use crate::db::Database;
use crate::error::Result;
use crate::exec::Db;
use crate::parts::PartLink;
use crate::parts::wire::Open;
use crate::physical::Plan;
use crate::txn::TxId;

/// What opens a part on each member, its morsels and threads aside.
pub(crate) struct Asking {
    pub(crate) open: Open,
}

impl Asking {
    /// The threads a member is asked to give the part, of `db` run on
    /// `degree` threads here. They are EXECUTOR.SPREAD_WORKERS, or as many
    /// as here.
    pub(crate) fn workers(&self, db: &Db, degree: usize) -> usize {
        match db.settings.count(crate::settings::EXECUTOR_SPREAD_WORKERS) {
            0 => degree,
            n => n,
        }
        .max(1)
    }
}

/// What opens the part `plan` of the statement of `tx`, if it can be sent.
pub(crate) fn asking(_plan: &Plan, (_db, _tx): (&Db, TxId)) -> Option<Asking> {
    None
}

/// Serves the part `link` asks of `db`.
pub(crate) fn serve(_db: &Database, _link: &dyn PartLink, _catch_up: Duration) -> Result<()> {
    Ok(())
}
