//! \[DESIGN\] What a change of settings moves while the database runs
//! (RULES.md D2520, D2521). The processors are counted again, and the
//! settings that follow them take their defaults anew
//! (`threads/processors.rs`). The buffer pool of the data file, or of a
//! database in memory once made, takes STORAGE.POOL_BYTES, and a store's
//! cache STORAGE.CACHE_BYTES, each growing or shrinking in place
//! (`disk/buffer/pool/resize.rs`, `disk/store/cache.rs`), each held to the
//! memory limit followed (`memory.rs`, RULES.md D2961).
//!
//! A growth is reserved of the memory budget. So a change the budget has
//! no room for is refused before it is made (SQLCODE -918), and leaves the
//! setting as it was, as a failed statement leaves no effect. A list of
//! USERS.PINNED is read as names before it is taken, so one malformed is
//! refused and the users pinned stay as they were (RULES.md D3381).

use super::super::{Database, State};
use crate::error::{Code, Result, SqlError};
use crate::settings::{self, STORAGE_CACHE_BYTES, USERS_PINNED, column_names};
use crate::threads::Follower;
use crate::value::{Decimal, Value};

impl State {
    /// Refuses `value` of the setting `key` as `room_taken` does, or if it
    /// is USERS.PINNED and names no list of users (RULES.md D3381).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 of a list malformed; those of `room_taken`.
    pub(super) fn value_taken(&self, key: settings::Key, value: &Value) -> Result<()> {
        if let Value::Char(list) = value
            && key == USERS_PINNED
            && column_names(list).is_none()
        {
            let why = format!("[EXTENSION] RULES.md D3381: USERS.PINNED takes user names by commas, each as SQL writes it, not {list}");
            return Err(SqlError::new(Code::Api, why));
        }
        self.room_taken(key, value)
    }

    /// Refuses `value` of the setting `key` if it is STORAGE.POOL_BYTES or
    /// STORAGE.CACHE_BYTES, of a pool or cache made, and its growth would
    /// take what the budget reserves past its limit.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget has no room for the growth.
    fn room_taken(&self, key: settings::Key, value: &Value) -> Result<()> {
        let made = if key == settings::POOL_BYTES {
            self.rekey.data().is_some() || self.pages.made_bytes().is_some()
        } else if key == STORAGE_CACHE_BYTES {
            self.files.caches()
        } else {
            return Ok(());
        };
        // Each as held to the memory limit followed (RULES.md D2961).
        let (before, after) = self.held_sizes(settings::pool_bytes(self.settings.get(key)), settings::pool_bytes(value));
        let more = after.saturating_sub(before);
        let (reserved, limit) = (self.memory.reserved(), self.memory.limit());
        if !made || reserved.saturating_add(more) <= limit {
            return Ok(());
        }
        Err(SqlError::new(
            Code::Resources,
            format!(
                "[DESIGN] RULES.md D2521: growing by {more} bytes needs more than the memory budget's {limit} less the {reserved} reserved"
            ),
        ))
    }
}

impl Database {
    /// Moves what the settings now published size while the database runs,
    /// as the module says.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if a growth refused before (`room_taken`) is refused
    /// now, as when another reservation came between.
    pub(super) fn apply_live(&self, st: &State) -> Result<()> {
        if st.jobs.processors().ask().is_some() {
            self.follow_count(st)?;
        }
        let sizes = st.memory_sizes();
        let pool = sizes.pool;
        st.pages.resize(pool)?;
        if let Some((data, _)) = st.rekey.data() {
            data.resize(pool)?;
        }
        // A store's cache is made by its opener of the value then, so the
        // first value applied is taken as it is, and each change after moves
        // it.
        if let Some(files) = self.files()? {
            let (want, before) = (sizes.cache, st.files.cache_bytes());
            let cached = files.dir.0.resize_cache((before != 0 && before != want).then_some(want))?;
            st.files.hold_cache(cached, want);
        }
        Ok(())
    }

    /// Sets the default of each setting that follows the processors to its
    /// multiple of their count now.
    fn follow_count(&self, st: &State) -> Result<()> {
        let count = st.jobs.processors().get();
        let followers = st.jobs.processors().followers();
        self.change(|state| {
            for f in &followers {
                let Some(key) = state.settings.key(&f.name) else { continue };
                state.settings.set_default(key, &whole(f.of(count)))?;
            }
            Ok(())
        })
    }

    /// \[DESIGN\] The processors the process may run on, as last counted
    /// (RULES.md D2520).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn processors(&self) -> Result<usize> {
        Ok(self.snapshot()?.jobs.processors().get())
    }

    /// \[DESIGN\] Counts the processors the process may run on again, as
    /// `turboreld` does on SIGHUP, and sets the defaults that follow them
    /// if the count changed (RULES.md D2520). It gives the count.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn reread_processors(&self) -> Result<usize> {
        let st = self.snapshot()?;
        if st.jobs.processors().ask().is_some() {
            self.follow_count(&st)?;
        }
        Ok(st.jobs.processors().get())
    }

    /// \[DESIGN\] Makes the default of the setting `name` follow the
    /// processors, `each` for each up to `most`, from now on, as a server's
    /// SERVER.WORKERS does (RULES.md D2520).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no such setting, or the database is closed.
    pub fn follow_processors(&self, name: &str, each: usize, most: usize) -> Result<()> {
        let st = self.snapshot()?;
        let follower = Follower { name: name.to_owned(), each, most };
        let default = whole(follower.of(st.jobs.processors().get()));
        self.change(|state| {
            let key = state.settings.known(name)?;
            state.settings.set_default(key, &default)
        })?;
        st.jobs.processors().follow(follower);
        Ok(())
    }

    /// \[DESIGN\] Counts `count` processors in place of the system's from
    /// the next counting on, or the system's again for none, so a test sees
    /// what a changed allowance does (RULES.md D2520).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    #[cfg(feature = "test-hooks")]
    pub fn simulate_processors(&self, count: Option<usize>) -> Result<()> {
        self.snapshot()?.jobs.processors().simulate(count);
        Ok(())
    }
}

/// The value of the whole number `n`.
fn whole(n: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(n).unwrap_or(i128::MAX), 0))
}
