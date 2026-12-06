//! The readers of a backup's databases (`databases.rs`). A reader begins
//! on a backup at random and holds its snapshot a while, so its following
//! checkpoints wait for it.

use turborel::db::Standby;
use turborel::error::Code;

use super::{READ_MOMENTS, Replicas, Violation};
use crate::database::rows;

impl Replicas {
    /// A reader begins on a backup's database, at random, if none is on
    /// it. Its read must be served, and its snapshot is held a while,
    /// during which the database's following checkpoints wait. A database
    /// whose replica left the group serves no read, nor does one awaiting
    /// its group's state, its journal lost (RULES.md D3806).
    pub(super) fn read(&mut self) -> Result<(), Violation> {
        let index = self.rng.index(self.replicas());
        let (Some(db), Some(driver)) = (self.database(index), self.runner.driver(index)) else { return Ok(()) };
        if driver.serving().is_some()
            || self.runner.host.kept().readers.get(index).is_some_and(Option::is_some)
            || self.runner.world().left(index)
            || Standby::awaits_state(&db)
        {
            return Ok(());
        }
        let session = db.session("APP");
        match rows(&session, "SELECT COUNT(*) FROM T") {
            Ok(_) => {
                self.report.backup_reads += 1;
                let until = self.runner.world().now() + self.rng.between(1, READ_MOMENTS);
                let mut kept = self.runner.host.kept();
                if kept.databases[index].is_some() {
                    kept.readers[index] = Some((session, until));
                }
                Ok(())
            }
            // A backup takes no change (SQLCODE -917), but serves reads.
            Err(Code::TransactionState) => Err(self.runner.world().fail(&format!("replica {}: a backup refused a read", index + 1))),
            // Before the primary's schema reached it, there is nothing to
            // read. If it was opened again meanwhile, its sessions begun
            // before are refused.
            Err(_) => Ok(()),
        }
    }

    /// The readers whose time came end their transactions.
    pub(super) fn end_reads(&mut self, now: u64) {
        let mut kept = self.runner.host.kept();
        for reader in &mut kept.readers {
            if reader.as_ref().is_some_and(|(_, until)| *until <= now)
                && let Some((session, _)) = reader.take()
            {
                let _ = session.commit();
            }
        }
    }
}
