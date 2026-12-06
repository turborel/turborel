//! \[DESIGN\] The clock and time zone of a statement's datetimes [ISO/IEC
//! 9075:1992 §4.5.1, §6.8]. It holds the clock the database reads
//! (`clock.rs`), and the instant and displacement a statement is bound
//! with.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Weak};

use super::{Database, State};
use crate::clock::Clock;
use crate::error::Result;
use crate::settings::Own;
use crate::value::datetime::{Now, utc_of_unix};

impl Database {
    /// \[DESIGN\] Sets the clock CURRENT_DATE, CURRENT_TIME and
    /// CURRENT_TIMESTAMP read, for the statements that begin after it. The
    /// clock's settings are declared, and their values told to it
    /// (`Configurable`, RULES.md D36).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned, or a setting it declares is
    /// refused (RULES.md D36).
    pub fn set_clock(&self, clock: Arc<dyn Clock>) -> Result<()> {
        let told = Arc::clone(&clock);
        self.change(|st| {
            st.declare_plugin(clock.name(), clock.configurable())?;
            // [EXTENSION] Every count's time begins by it now (RULES.md D2550).
            let now = clock.now();
            st.ran.counts_since.set(now);
            st.index_uses.values().for_each(|uses| uses.restamp(now));
            st.locks.values().for_each(|lock| lock.activity.restamp(now));
            st.ran.statements.clocked(Arc::clone(&clock));
            st.clock = clock;
            Ok(())
        })?;
        self.tell_plugin(told.configurable())
    }
}

impl State {
    /// [ISO/IEC 9075:1992 §6.8 GR3, §4.5.1] What a statement begun now,
    /// under the settings `own` sets, is bound with. That is the clock's
    /// instant, and the time zone displacement SESSION.TIME_ZONE gives, as
    /// it was parsed when set (`settings/zone.rs`, RULES.md D3861).
    pub(crate) fn now(&self, own: &Own) -> Now {
        Now { utc: utc_of_unix(self.clock.now()), zone: own.zone().unwrap_or_else(|| self.settings.zone()) }
    }
}

/// \[DESIGN\] [ISO/IEC 9075:1992 §6.8 GR3, §4.5.1] What a session's
/// statement is bound with, and the database's time zone displacement as
/// the session last read it, with the snapshot it read it of (RULES.md
/// D3861). A snapshot's definitions never change once published, so the
/// displacement holds while the snapshot is the one a statement runs on.
/// The snapshot is held weakly, so it is let go as ever, and its place is
/// not taken by another while it is held.
#[derive(Default)]
pub(super) struct Moment {
    /// The instant of the statement running and its displacement.
    now: Cell<Now>,
    /// The database's displacement, and the snapshot it was read of.
    kept: RefCell<Option<(Weak<State>, i16)>>,
}

impl Moment {
    /// What the statement running is bound with.
    pub(super) fn get(&self) -> Now {
        self.now.get()
    }

    /// A statement begins on `st`, under the settings `own` sets.
    pub(super) fn begin(&self, st: &Arc<State>, own: &Own) {
        let zone = own.zone().unwrap_or_else(|| self.database_zone(st));
        self.now.set(Now { utc: utc_of_unix(st.clock.now()), zone });
    }

    /// The database's displacement in `st`, read again only of a snapshot
    /// other than the one it was last read of.
    fn database_zone(&self, st: &Arc<State>) -> i16 {
        let mut kept = self.kept.borrow_mut();
        if let Some((of, zone)) = kept.as_ref()
            && std::ptr::eq(of.as_ptr(), Arc::as_ptr(st))
        {
            return *zone;
        }
        let zone = st.settings.zone();
        *kept = Some((Arc::downgrade(st), zone));
        zone
    }
}
