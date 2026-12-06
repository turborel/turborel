//! What an image holds of a snapshot after its tables' and indexes'
//! locators (`db/image.rs`), in the order it came to hold each, which a
//! range made new for a split also takes of its source (RULES.md D3791).

use super::Snapshot;
use crate::bytes::Reader;
use crate::error::Result;

impl Snapshot {
    /// Writes what an image holds of it after its tables' and indexes'
    /// locators, as it came to hold them: sign-ins, default roles, future
    /// grants, cutoffs, protected users, logs of statements, wide future
    /// grants and comments.
    pub(in crate::db) fn put_later(&self, out: &mut Vec<u8>) {
        crate::db::users::put_sign_ins(out, &self.sign_ins);
        crate::db::users::put_default_roles(out, &self.default_roles);
        crate::catalog::future::put_future_grants(out, &self.future);
        crate::db::users::put_cutoffs(out, &self.cutoffs);
        crate::db::users::put_protected_users(out, &self.protected);
        let (logs, entries) = &self.statement_logs;
        crate::db::users::put_kept(out, logs, entries);
        crate::catalog::future::put_wide_future_grants(out, &self.future);
        crate::catalog::comments::put_comments(out, &self.comments);
    }

    /// Reads what `put_later` wrote into it.
    ///
    /// # Errors
    ///
    /// The reader's, if they are malformed.
    pub(in crate::db) fn get_later(&mut self, r: &mut Reader<'_>) -> Result<()> {
        self.sign_ins = crate::db::users::sign_ins(r)?;
        self.default_roles = crate::db::users::default_roles(r)?;
        self.future = crate::catalog::future::future_grants(r)?;
        self.cutoffs = crate::db::users::cutoffs(r)?;
        self.protected = crate::db::users::protected_users(r)?;
        self.statement_logs = crate::db::users::statement_logs(r)?;
        self.future.extend(crate::catalog::future::wide_future_grants(r)?);
        self.comments = crate::catalog::comments::comments(r)?;
        Ok(())
    }
}
