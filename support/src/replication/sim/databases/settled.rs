//! What the end of a run of real databases compares, and the wait before
//! it for a primary whose reads are confirmed (RULES.md D1417).

use turborel::db::Database;

use super::super::ground::SYNC_GRACE;
use super::{READERS, Replicas, Violation};
use crate::database::{contents, rows};

impl Replicas {
    /// Moves the group on until one replica alone serves as primary and its
    /// lease confirms its reads now (RULES.md D1417), as a client reads
    /// again once a read its primary's lease does not confirm is refused.
    /// A lease may have lapsed as the run ends, and the moments after renew
    /// it. It waits no longer than a sync is waited for (`SYNC_GRACE`), so
    /// a group that never settles is refused its read as before.
    ///
    /// # Errors
    ///
    /// The first violation found as the group moves on.
    pub(super) fn settle_reads(&mut self) -> Result<(), Violation> {
        loop {
            let serving: Vec<_> = (0..self.replicas()).filter_map(|i| self.runner.driver(i)).filter(|d| d.serving().is_some()).collect();
            let settled = serving.len() == 1 && serving.iter().all(|d| d.confirms_reads());
            let late = {
                let world = self.runner.world();
                world.now() > world.end() + SYNC_GRACE
            };
            if settled || late {
                return Ok(());
            }
            self.moments(1)?;
        }
    }
}

/// What `db` holds that a run compares, its readers' rows and indexes and
/// each user's limits, how it signs in, its default role, whether it holds
/// USER_ADMIN and REPLICATION_ADMIN, whether the owner protects it and
/// whether its log of statements is on, and the log's entries, read
/// through the API so no session of a user ends as its database is opened
/// again (RULES.md D1485, D2602, D2730, D2741, D2951, D2981, D2985, D3063).
/// The remarks on the readers' tables and columns are read as their rows
/// are (RULES.md D3580).
pub(super) fn held(db: &Database) -> Vec<String> {
    let mut found = contents(db, &READERS);
    for &reader in &READERS {
        let s = db.session(reader);
        let tables = "SELECT TABLE_NAME, REMARKS FROM INFORMATION_SCHEMA.TABLES WHERE REMARKS IS NOT NULL ORDER BY 1";
        let columns = "SELECT TABLE_NAME, COLUMN_NAME, REMARKS FROM INFORMATION_SCHEMA.COLUMNS WHERE REMARKS IS NOT NULL ORDER BY 1, 2";
        for sql in [tables, columns] {
            found.extend(rows(&s, sql).unwrap().into_iter().map(|row| format!("{reader} remark: {row}")));
        }
        s.commit().unwrap();
    }
    found.extend(db.statement_log().unwrap().iter().map(|(_, entry)| format!("entry {entry:?}")));
    for user in db.users().unwrap() {
        let user_held = (
            db.user_limits(&user).unwrap(),
            db.sign_in(&user).unwrap(),
            db.default_role(&user).unwrap(),
            db.holds_user_admin(&user).unwrap(),
            db.holds_replication_admin(&user).unwrap(),
            db.is_protected(&user).unwrap(),
            db.logs_statements(&user).unwrap(),
        );
        found.push(format!("user {user}: {user_held:?}"));
    }
    found
}
