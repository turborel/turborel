//! \[EXTENSION\] A user's limits (RULES.md D1485, D1486). A user may have a
//! CONNECTION LIMIT, the most connections its clients hold at once, a
//! STATEMENT LIMIT, the most statements its sessions run at once, and a
//! WORKER LIMIT, the most of the executor's workers its statements hold at
//! once. They are definitions, kept with the users, logged, checkpointed
//! and so replicated as users are, and made outside any transaction.
//!
//! A server refuses a login past its user's CONNECTION LIMIT (SQLSTATE
//! 08004), as past SERVER.MAX_CONNECTIONS. A statement past its user's
//! STATEMENT LIMIT is refused at once (SQLCODE -918), as a prepared
//! statement past SERVER.MAX_STATEMENTS is, so no session waits holding a
//! worker of the server's. A statement run directly or prepared, a cursor
//! opened, and the API's prepare, cursor declared, plan explained, table
//! resealed and own schema made, counts while its call runs. A call made
//! within one that holds a place takes none more, so EXECUTE and a GQL
//! request count once. A FETCH, COMMIT, ROLLBACK, CLOSE and GET
//! DIAGNOSTICS do not, so a session refused can still end its
//! transaction. What the database does with no session counts under no
//! user's limit. The WORKER LIMIT is a share of the executor's workers
//! (`threads/share.rs`), which slows a statement and never refuses it.
//!
//! A limit lowered leaves what is held past it as it is. The connections
//! and statements past it go on, and none more is taken until enough end.
//!
//! What a user's sessions hold now is one gauge per user, its counts each
//! alone on its cache lines (RULES.md D782). A session keeps its user's
//! gauge between calls, so a call takes the database's map of gauges only
//! as its session first meets a limit. A session of a user with no limit
//! counts nothing, and while no user has one a call looks at no gauge.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Users, refused};
use crate::ast::{LimitedResource, SqlStatement, UserLimit};
use crate::bytes::{Put, Reader};
use crate::db::{Call, Database, Session, State};
use crate::error::{Code, Result, SqlError};
use crate::log::record::Change;
use crate::sync::{Alone, lock_builtin};
use crate::threads::{Share, SharedWorkers};

/// \[EXTENSION\] A user's limits, each none where it has none (RULES.md
/// D1485).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UserLimits {
    /// Its CONNECTION LIMIT, the connections its clients hold at once.
    pub connections: Option<u32>,
    /// Its STATEMENT LIMIT, the statements its sessions run at once.
    pub statements: Option<u32>,
    /// Its WORKER LIMIT, the executor's workers its statements hold at once.
    pub workers: Option<u32>,
}

impl UserLimits {
    /// The limit of `resource`, if it has one.
    pub fn of(&self, resource: LimitedResource) -> Option<u32> {
        match resource {
            LimitedResource::Connection => self.connections,
            LimitedResource::Statement => self.statements,
            LimitedResource::Worker => self.workers,
        }
    }

    /// Whether it has no limit at all.
    pub fn is_none(&self) -> bool {
        *self == UserLimits::default()
    }

    /// These, with each of `changes` set, or taken away for none. The
    /// resources `changes` names not stay as they are.
    #[must_use]
    pub fn with(mut self, changes: &[UserLimit]) -> UserLimits {
        for &(resource, most) in changes {
            match resource {
                LimitedResource::Connection => self.connections = most,
                LimitedResource::Statement => self.statements = most,
                LimitedResource::Worker => self.workers = most,
            }
        }
        self
    }

    /// Each limit, in the order a record keeps them.
    fn each(&self) -> [Option<u32>; 3] {
        [self.connections, self.statements, self.workers]
    }
}

/// Writes the user `name` and then its `limits`, each as whether it is set
/// and its value, as the log and a checkpoint keep them.
pub(crate) fn put_limits(out: &mut Vec<u8>, name: &str, limits: &UserLimits) {
    out.put_str(name);
    for most in limits.each() {
        out.put_u8(u8::from(most.is_some()));
        out.put_u32(most.unwrap_or(0));
    }
}

/// The limits `put_limits` wrote after the user's name, which is read
/// first.
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon.
pub(crate) fn limits(r: &mut Reader<'_>) -> Result<UserLimits> {
    let mut one = || -> Result<Option<u32>> {
        let set = r.u8()? != 0;
        let most = r.u32()?;
        Ok(set.then_some(most))
    };
    Ok(UserLimits { connections: one()?, statements: one()?, workers: one()? })
}

impl Users {
    /// The limits of the user `name`, none of each if it has none.
    pub(crate) fn limits_of(&self, name: &str) -> UserLimits {
        self.limits.get(name).copied().unwrap_or_default()
    }

    /// Whether any user has a limit.
    pub(crate) fn limited(&self) -> bool {
        !self.limits.is_empty()
    }

    /// The users with a limit, and their limits, in order of name.
    pub(crate) fn all_limits(&self) -> impl Iterator<Item = (&String, &UserLimits)> {
        self.limits.iter()
    }

    /// Sets the limits of `name`, as a log record or a checkpoint says. The
    /// record was checked when it was made.
    pub(crate) fn replay_limits(&mut self, name: &str, limits: UserLimits) {
        let all = Arc::make_mut(&mut self.limits);
        if limits.is_none() {
            all.remove(name);
        } else {
            all.insert(name.to_owned(), limits);
        }
    }
}

impl State {
    /// Sets the limits of the user `name` to `limits`, and logs it.
    pub(super) fn define_limits(&mut self, name: &str, limits: UserLimits) -> Result<()> {
        if !self.users.exists(name) {
            return Err(refused(&format!("there is no user {name}")));
        }
        self.users.replay_limits(name, limits);
        self.log_definition(None, Change::UserLimits { name: name.to_owned(), limits })
    }
}

impl Database {
    /// \[EXTENSION\] Sets the limits of the user `name` to `limits`, each
    /// none taken away (RULES.md D1485). What its sessions hold past a
    /// limit lowered goes on, and nothing more is taken until enough ends.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user; any error of the log.
    pub fn set_user_limits(&self, name: &str, limits: UserLimits) -> Result<()> {
        self.change(|st| st.define_limits(name, limits))
    }

    /// \[EXTENSION\] Sets the limits of the user `name` that `changes`
    /// names, as ALTER USER does, the others as they are, in one change
    /// (RULES.md D1485).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user; any error of the log.
    pub(in crate::db) fn change_user_limits(&self, name: &str, changes: &[UserLimit]) -> Result<()> {
        self.change(|st| {
            let limits = st.users.limits_of(name).with(changes);
            st.define_limits(name, limits)
        })
    }

    /// \[EXTENSION\] The limits of the user `name`, none of each if it has
    /// none or is no user (RULES.md D1485).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn user_limits(&self, name: &str) -> Result<UserLimits> {
        Ok(self.snapshot()?.users.limits_of(name))
    }
}

/// \[EXTENSION\] What one user's sessions hold now: the statements they
/// run, and the places of the user's share of the workers (RULES.md D1486).
#[derive(Debug, Default)]
pub(crate) struct Gauge {
    statements: Alone<AtomicUsize>,
    workers: Arc<SharedWorkers>,
}

/// \[EXTENSION\] The gauge of each user whose limits a session has met, by
/// name (RULES.md D1486).
#[derive(Debug, Default)]
pub(crate) struct Gauges(std::sync::Mutex<BTreeMap<String, Arc<Gauge>>>);

impl Gauges {
    /// The gauge of `user`, made as it is first asked for.
    fn of(&self, user: &str) -> Arc<Gauge> {
        Arc::clone(lock_builtin(&self.0).entry(user.to_owned()).or_default())
    }
}

/// \[EXTENSION\] A statement of a user's counted running under its
/// STATEMENT LIMIT, until it is dropped as its call ends (RULES.md D1486).
/// While it runs, its session holds a place, so a call it makes within it
/// takes none more.
#[derive(Debug)]
pub(crate) struct Running<'s> {
    gauge: Arc<Gauge>,
    held: &'s Cell<bool>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.gauge.statements.0.fetch_sub(1, Ordering::AcqRel);
        self.held.set(false);
    }
}

/// \[EXTENSION\] What a session keeps of its user's limits between calls:
/// the gauge of the user it last met a limit of, whether its calls run
/// within a share of the workers, and whether a statement of it holds a
/// place now (RULES.md D1486).
#[derive(Debug, Default)]
pub(crate) struct Kept {
    gauge: RefCell<Option<(String, Arc<Gauge>)>>,
    shared: Cell<bool>,
    held: Cell<bool>,
}

/// The refusal of a statement past its user's STATEMENT LIMIT (SQLCODE
/// -918), as a prepared statement past SERVER.MAX_STATEMENTS is refused.
fn too_many(user: &str, most: u32) -> SqlError {
    let msg = format!("[EXTENSION] RULES.md D1486: the user {user} runs at most {most} statements at once (its STATEMENT LIMIT)");
    SqlError::new(Code::Resources, msg)
}

/// Whether `stmt` runs uncounted by a STATEMENT LIMIT, as one that ends
/// a transaction, fetches from or closes a cursor opened, or reads the
/// diagnostics area does.
fn uncounted(stmt: &SqlStatement) -> bool {
    matches!(
        stmt,
        SqlStatement::Commit
            | SqlStatement::Rollback
            | SqlStatement::Fetch { .. }
            | SqlStatement::Close(_)
            | SqlStatement::GetDiagnostics(_)
    )
}

impl Session {
    /// \[EXTENSION\] (RULES.md D1486) `parsed`, admitted in `call` under its
    /// session user's STATEMENT LIMIT unless it runs uncounted, or else
    /// refused, with the place it took, which it holds while it runs. A
    /// statement that does not parse is refused for that, not counted.
    pub(in crate::db) fn admit_statement<S: std::ops::Deref<Target = SqlStatement>>(
        &self,
        call: &Call<'_>,
        parsed: Result<S>,
    ) -> (Result<S>, Option<Running<'_>>) {
        if !matches!(parsed.as_deref().map(uncounted), Ok(false)) {
            return (parsed, None);
        }
        match self.admit(call) {
            Ok(running) => (parsed, running),
            Err(e) => (Err(e), None),
        }
    }

    /// \[EXTENSION\] (RULES.md D1486) Admits the call `call` under its
    /// session user's STATEMENT LIMIT, and sets the share of the workers it
    /// runs within. It gives the place it took, which the call holds while
    /// it runs. A call made within a statement holding a place, as EXECUTE
    /// IMMEDIATE prepares and runs its statement, takes none more.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the user's sessions run as many statements as its
    /// STATEMENT LIMIT allows.
    pub(in crate::db) fn admit(&self, call: &Call<'_>) -> Result<Option<Running<'_>>> {
        let st = call.state();
        if self.limits.held.get() || (!st.users.limited() && !self.limits.shared.get()) {
            return Ok(None);
        }
        let user = self.user_identifier.borrow().clone();
        let limits = st.users.limits_of(&user);
        let gauge = (limits.statements.is_some() || limits.workers.is_some()).then(|| self.gauge_of(&user));
        let places = |(g, most): (&Arc<Gauge>, u32)| Share::new(&g.workers, usize::try_from(most).unwrap_or(usize::MAX));
        let share = gauge.as_ref().zip(limits.workers).map(places);
        self.limits.shared.set(share.is_some());
        self.stop.set_share(share);
        let (Some(gauge), Some(most)) = (gauge, limits.statements) else { return Ok(None) };
        let counted = &gauge.statements.0;
        if crate::threads::below(counted, usize::try_from(most).unwrap_or(usize::MAX)).is_none() {
            return Err(too_many(&user, most));
        }
        self.limits.held.set(true);
        Ok(Some(Running { gauge, held: &self.limits.held }))
    }

    /// The gauge of `user`, kept from the session's last call of that user.
    fn gauge_of(&self, user: &str) -> Arc<Gauge> {
        let mut kept = self.limits.gauge.borrow_mut();
        if let Some((name, gauge)) = kept.as_ref()
            && name == user
        {
            return Arc::clone(gauge);
        }
        let gauge = self.db.gauges().of(user);
        *kept = Some((user.to_owned(), Arc::clone(&gauge)));
        gauge
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1485. Limits are written and read
    /// back whole, each set or not, 0 among them. A change sets the
    /// resources it names and leaves the others. Limits all taken away are
    /// none.
    #[test]
    fn limits_are_kept_and_changed_by_resource() {
        let limits = UserLimits { connections: Some(0), statements: None, workers: Some(u32::MAX) };
        let mut out = Vec::new();
        put_limits(&mut out, "ANN", &limits);
        let mut r = Reader::new(&out, "limits");
        assert_eq!((r.str().unwrap(), super::limits(&mut r).unwrap()), ("ANN".to_owned(), limits));
        let changed = limits.with(&[(LimitedResource::Statement, Some(2)), (LimitedResource::Worker, None)]);
        assert_eq!(changed, UserLimits { connections: Some(0), statements: Some(2), workers: None });
        assert_eq!(changed.of(LimitedResource::Statement), Some(2));
        assert!(!changed.is_none());
        assert!(changed.with(&[(LimitedResource::Connection, None), (LimitedResource::Statement, None)]).is_none());
    }
}
