//! \[DESIGN\] The file descriptors the databases a server serves share
//! (RULES.md D3703, `descriptors.rs`). The process has one soft limit of
//! descriptors, and each database its own FILES.MAX_OPEN. So once the
//! server follows the limit, each database's default is an equal share of
//! what the connections and threads leave, set again as a database is
//! served, and the connections taken are held to what the files set leave
//! room for. A value set stands over the default, and the room counts it.

use std::sync::PoisonError;

use turborel::db::Database;
use turborel::error::Result;
use turborel::value::{Decimal, Value};

use super::Databases;
use crate::descriptors::{self, Sharers};
use crate::settings::{MAX_CONNECTIONS, MAX_LOGINS, WORKERS, count};

/// The setting of the most files of a database open at once.
const FILES_MAX_OPEN: &str = "FILES.MAX_OPEN";
/// FILES.MAX_OPEN's greatest value.
const FILES_MOST: u32 = u32::MAX;

impl Databases {
    /// \[DESIGN\] Sizes FILES.MAX_OPEN's default of the default database
    /// and of each served beside it, now and as each is served after, of
    /// `soft`, the soft limit of the process's descriptors, as `turboreld`
    /// gives the one it took (`descriptors::take_limit`, RULES.md D3703,
    /// D3708), `usize::MAX` for none.
    ///
    /// # Errors
    ///
    /// As setting the default database's default fails, as once it is
    /// closed.
    pub fn follow_descriptors(&self, soft: usize) -> Result<()> {
        *self.0.descriptors.lock().unwrap_or_else(PoisonError::into_inner) = Some(soft);
        self.size_files(soft)
    }

    /// Sizes the files of every database served again, as one is served
    /// from now on, if the server follows a limit. One that cannot take it,
    /// as one closing, is passed by, as it is served all the same.
    pub(super) fn share_descriptors(&self) {
        let soft = *self.0.descriptors.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(soft) = soft {
            drop(self.size_files(soft));
        }
    }

    /// \[DESIGN\] The connections the descriptors have room for beside the
    /// files every database served may hold open and their threads, none
    /// if the server follows no limit (RULES.md D3703). A database whose
    /// FILES.MAX_OPEN is 0, no limit, counts none.
    pub(crate) fn connections_room(&self) -> Option<usize> {
        let soft = (*self.0.descriptors.lock().unwrap_or_else(PoisonError::into_inner))?;
        let files = self.all().iter().map(|db| count(db, FILES_MAX_OPEN)).fold(0_usize, usize::saturating_add);
        Some(descriptors::connections_within(soft, files, self.sharers()))
    }

    /// Sets each database's FILES.MAX_OPEN default to its share of `soft`.
    ///
    /// # Errors
    ///
    /// As setting the default database's default fails.
    fn size_files(&self, soft: usize) -> Result<()> {
        // No more than the setting takes, as under no limit (RULES.md D3708).
        let most = usize::try_from(FILES_MOST).unwrap_or(usize::MAX);
        let each = whole(descriptors::files_each(soft, self.sharers()).min(most));
        for db in self.served_beside() {
            drop(db.set_setting_default(FILES_MAX_OPEN, &each));
        }
        self.0.home.set_setting_default(FILES_MAX_OPEN, &each)
    }

    /// What shares the descriptors now, of the default database's
    /// settings.
    fn sharers(&self) -> Sharers {
        let home = &self.0.home;
        let threads = count(home, WORKERS).saturating_add(count(home, MAX_LOGINS));
        Sharers { connections: count(home, MAX_CONNECTIONS), threads, databases: self.served_beside().len().saturating_add(1) }
    }

    /// The default database and those served beside it.
    fn all(&self) -> Vec<Database> {
        let mut all = self.served_beside();
        all.push(self.0.home.clone());
        all
    }
}

/// The value of the whole number `n`.
fn whole(n: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(n).unwrap_or(i128::MAX), 0))
}
