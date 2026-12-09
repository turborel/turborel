//! \[DESIGN\] A database's services (RULES.md D57). A database opened from
//! its files keeps how it was opened. So a replica's database that was
//! deposed is opened again in place (`db/standby/reopen.rs`), as the same
//! handle with its jobs, settings and sinks. Each time, it begins another
//! service, and a session of an earlier one is refused.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use super::super::standby::Opening;
use super::{Database, State};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::sync::{lock, lock_builtin};
use crate::threads::JobHandle;

/// \[DESIGN\] What a database kept by no group keeps to be opened again in
/// place once its log failed (`standby/alone.rs`, RULES.md D3820).
#[derive(Default)]
pub(in crate::db) struct Alone {
    /// Whether a try to open it again failed part way, giving its files up,
    /// so the next try is owed though no failure of its log stopped the
    /// service it has now.
    owed: AtomicBool,
    /// The job that opens it again, once a program asked for it.
    pub(in crate::db) job: OnceLock<JobHandle>,
}

impl Database {
    /// The service it is in, 0 until it is first opened again in place.
    pub(in crate::db) fn service(&self) -> u64 {
        self.0.service.load(Ordering::Acquire)
    }

    /// Refuses a call of a session of service `of`, begun before the
    /// database was opened again in place.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08006) if `of` is not the service it is in.
    /// The session is then of no further use, as after a connection lost,
    /// and its client connects again (RULES.md D1413).
    pub(in crate::db) fn refuse_earlier(&self, of: u64) -> Result<()> {
        if of == self.service() {
            return Ok(());
        }
        let msg = "[DESIGN] RULES.md D57, D1413: the session's database was opened again since it began, so connect again";
        Err(SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_FAILURE))
    }

    /// \[DESIGN\] Refuses a login while the database is being opened again
    /// in place (RULES.md D57, D1413), as until then its users and rows are
    /// those of its last checkpoint, or none, not those it held. One whose
    /// opening again STORAGE.MAX_BYTES refused, and which waits for room to
    /// be tried again, is refused as that refusal says, not as a moment's
    /// wait (RULES.md D3641).
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08T02) while it is being opened again;
    /// SQLCODE -918 (SQLSTATE 53100) while that waits for room.
    pub fn refuse_while_reopening(&self) -> Result<()> {
        if !self.0.reopening.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Some(waiting) = lock_builtin(&self.0.waiting_room).clone() {
            return Err(waiting);
        }
        let msg = "[DESIGN] RULES.md D57, D1413: the database is being opened again, so connect again once it is open";
        Err(SqlError::new(Code::Connection, msg).with_state(SqlState::REOPENING))
    }

    /// \[DESIGN\] The service a login begins in, refused while the database
    /// is being opened again (`refuse_while_reopening`), or while it holds
    /// none of its group's state (`refuse_awaiting_state`). Its exchange
    /// reads the users as they are then (RULES.md D1427).
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08T02) while it is being opened again, or
    /// awaits its group's state.
    pub fn login_service(&self) -> Result<u64> {
        let service = self.service();
        self.refuse_while_reopening()?;
        self.refuse_awaiting_state()?;
        self.refuse_while_rejoining()?;
        Ok(service)
    }

    /// \[DESIGN\] Refuses a login while the database holds none of its
    /// group's state and awaits it, made anew in a directory marked made
    /// again or its log lost (RULES.md D4200). Its users are then none of
    /// its group's, so a refusal of a password would be false. The login is
    /// refused as one to make again, as while it is opened again in place
    /// (RULES.md D2918), and no failed login is counted.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08T02) while it awaits its group's state.
    fn refuse_awaiting_state(&self) -> Result<()> {
        if self.holds_no_group_state()? {
            let msg = "[DESIGN] RULES.md D4200: the member awaits its group's state, so connect again once it is installed";
            return Err(SqlError::new(Code::Connection, msg).with_state(SqlState::REOPENING));
        }
        Ok(())
    }

    /// \[DESIGN\] Refuses a login while its log, a group's, holds it as its
    /// replica, made again after a crash, rejoins the group (RULES.md
    /// D4144). Its users and rows may then be older than those it served.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08T02) while the replica rejoins.
    fn refuse_while_rejoining(&self) -> Result<()> {
        let log = self.snapshot().ok().and_then(|st| st.log.clone());
        log.map_or(Ok(()), |log| log.refuse_logins())
    }

    /// \[DESIGN\] Refuses a login begun in service `of` that the database was
    /// opened again since, or is being opened again (RULES.md D1427). Its
    /// exchange may have read the users of the state a reopen begins from,
    /// which has none, so its refusal says nothing of the user's password.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08T02) if the database was or is being opened
    /// again since the login began.
    pub fn refuse_reopened_since(&self, of: u64) -> Result<()> {
        if of != self.service() {
            let msg = "[DESIGN] RULES.md D1427: the database was opened again while the login was checked, so connect again";
            return Err(SqlError::new(Code::Connection, msg).with_state(SqlState::REOPENING));
        }
        self.refuse_while_reopening()?;
        self.refuse_while_rejoining()
    }

    /// \[EXTENSION\] Marks a standby being promoted as being opened, so no
    /// login nor any session's statement is served until `service_opened`,
    /// once its branches are kept again with their locks (RULES.md D4304,
    /// D4210).
    pub(in crate::db) fn service_opening(&self) {
        self.0.reopening.store(true, Ordering::Release);
    }

    /// The service begun by `restart_service` or a promotion opened, so
    /// logins are taken again.
    pub(in crate::db) fn service_opened(&self) {
        lock_builtin(&self.0.waiting_room).take();
        self.0.reopening.store(false, Ordering::Release);
    }

    /// \[DESIGN\] Notes `refused`, the failure of a try to open it again in
    /// place, which logins then meet while it is still being opened again,
    /// if STORAGE.MAX_BYTES refused it (RULES.md D3641). It is given as
    /// the refusal of the opening, which says what refused it and what an
    /// operator does, and the replica tries again as the room allows. Any
    /// other failure leaves logins refused as being opened again.
    pub(in crate::db) fn note_reopen_refused(&self, refused: SqlError) -> SqlError {
        if refused.sqlstate() != SqlState::DISK_FULL {
            lock_builtin(&self.0.waiting_room).take();
            return refused;
        }
        let why = format!(
            "[DESIGN] RULES.md D3641: the database could not be opened again in place, as STORAGE.MAX_BYTES leaves its files no room for \
             what opening writes, so raise STORAGE.MAX_BYTES or free files. It is tried again meanwhile, and at once as the limit is \
             raised ({})",
            refused.described()
        );
        let waiting = SqlError::new(Code::Resources, why).with_state(SqlState::DISK_FULL);
        *lock_builtin(&self.0.waiting_room) = Some(waiting.clone());
        waiting
    }

    /// \[DESIGN\] Retires it, as its replica was removed from its group
    /// (RULES.md D57). The handle keeps that, so a try to open it again in
    /// place that failed part way loses no retirement.
    pub(in crate::db) fn mark_retired(&self) {
        self.0.retired.store(true, Ordering::Release);
    }

    /// Whether its replica was removed from its group.
    pub(in crate::db) fn marked_retired(&self) -> bool {
        self.0.retired.load(Ordering::Acquire)
    }

    /// What it keeps to be opened again in place once its log failed
    /// (RULES.md D3820).
    pub(in crate::db) fn alone(&self) -> &Alone {
        &self.0.alone
    }

    /// \[DESIGN\] Notes a try to open it again in place under way, `owed`,
    /// or done (RULES.md D3820). One that fails part way leaves it noted, so
    /// the next is owed.
    pub(in crate::db) fn mark_reopen(&self, owed: bool) {
        self.0.alone.owed.store(owed, Ordering::Release);
    }

    /// Whether a try to open it again in place is owed (`mark_reopen`).
    pub(in crate::db) fn reopen_marked(&self) -> bool {
        self.0.alone.owed.load(Ordering::Acquire)
    }

    /// Keeps how it was first opened from its files, unless it keeps one.
    pub(in crate::db) fn keep_opening(&self, opening: Opening) -> Result<()> {
        lock(&self.0.opening)?.get_or_insert_with(|| Arc::new(opening));
        Ok(())
    }

    /// \[EXTENSION\] Keeps `opening` from now on in place of the one it
    /// kept, as it is opened again over another file system (RULES.md D3753).
    pub(in crate::db) fn replace_opening(&self, opening: Opening) -> Result<()> {
        *lock(&self.0.opening)? = Some(Arc::new(opening));
        Ok(())
    }

    /// How it was first opened from its files, if it was.
    pub(in crate::db) fn opening(&self) -> Result<Option<Arc<Opening>>> {
        Ok(lock(&self.0.opening)?.clone())
    }

    /// Begins another service over `state`, the database as it was before
    /// it was first opened from its files, with its node's values, its
    /// generation and its system tables as they stand once it holds the
    /// turn. Its files are given up, and its
    /// transactions in doubt let go, as recovery from its files decides
    /// them. The sessions of earlier services are refused from now on. It
    /// holds the turn to change the definitions as the service changes, so
    /// a change of a call admitted before is refused from then on, and none
    /// is made on `state` (`refuse_unadmitted`, RULES.md D1413).
    pub(in crate::db) fn restart_service(&self, mut state: State) -> Result<()> {
        service_paused();
        let _turn = self.take_turn()?;
        // [DESIGN] RULES.md D4316. What the service ending carries over is
        // read once the turn is held, so no change made meanwhile is lost.
        let now = self.snapshot()?;
        state.generation = now.generation.saturating_add(1);
        state.system.clone_from(&now.system);
        // [DESIGN] RULES.md D3321. A node's values are in no image nor log,
        // so those set since the first opening are carried over.
        state.settings.take_node_values(&now.settings);
        drop(now);
        // [DESIGN] RULES.md D3460. Nor are the shares of the memory limit
        // the budget follows, so the budget, pool and cache keep them.
        state.follow_defaults()?;
        state.published()?;
        *lock(&self.0.files)? = None;
        lock(&self.0.in_doubt)?.clear();
        // Before the service changes, so a login that sees the new service
        // sees it being opened.
        self.0.reopening.store(true, Ordering::Release);
        self.0.service.fetch_add(1, Ordering::AcqRel);
        self.publish(state)
    }
}

/// Runs what this thread's next service begun in place was given to run
/// first, if any (`Database::pause_next_service`).
fn service_paused() {
    #[cfg(feature = "test-hooks")]
    if let Some(pause) = SERVICE_PAUSE.with(std::cell::RefCell::take) {
        pause();
    }
}

#[cfg(feature = "test-hooks")]
impl Database {
    /// \[DESIGN\] Runs `pause` on this thread as its next service ending in
    /// place begins the next, before it takes the turn (RULES.md D4316). So
    /// a test sets a node's value while a database is opened again.
    pub fn pause_next_service(pause: Box<dyn FnOnce()>) {
        SERVICE_PAUSE.with(|slot| slot.replace(Some(pause)));
    }
}

#[cfg(feature = "test-hooks")]
std::thread_local! {
    /// What this thread's next service begun in place runs first (`pause_next_service`).
    static SERVICE_PAUSE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
