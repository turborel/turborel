//! \[DESIGN\] The clock and time zone of a statement's datetimes [ISO/IEC
//! 9075:1992 §4.5.1, §6.8]. It holds the clock the database reads
//! (`clock.rs`), and the instant and displacement a statement is bound
//! with.

use std::cell::Cell;
use std::sync::Arc;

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
    /// instant, and the displacement the session holds, parsed when it was
    /// set or when the session began (`settings/zone.rs`), or for a
    /// statement of no session the database's SESSION.TIME_ZONE, parsed
    /// now (RULES.md D3861).
    pub(crate) fn now(&self, own: &Own) -> Now {
        Now { utc: utc_of_unix(self.clock.now()), zone: own.zone().unwrap_or_else(|| self.settings.zone()) }
    }
}

/// \[DESIGN\] [ISO/IEC 9075-2:2023 §4.45.2, §19.4 GR1] What a session's
/// statement is bound with, and the session's original time zone
/// displacement. A session has an original displacement and a current
/// default one, both first an implementation-defined value (ID044), and
/// the original cannot be changed. The value is the database's
/// SESSION.TIME_ZONE as the session's first statement begins, kept from
/// then on, so a later change of the database's leaves the session's
/// displacement as it was. The current default one is the session's own
/// SESSION.TIME_ZONE while it set one, by SET TIME ZONE or SET
/// SESSION.TIME_ZONE, else the original, as SET TIME ZONE LOCAL leaves it
/// [GR1a] (RULES.md D3861).
#[derive(Default)]
pub(super) struct Moment {
    /// The instant of the statement running and its displacement.
    now: Cell<Now>,
    /// The session's original displacement, once its first statement
    /// began.
    original: Cell<Option<i16>>,
}

impl Moment {
    /// What the statement running is bound with.
    pub(super) fn get(&self) -> Now {
        self.now.get()
    }

    /// A statement begins on `st`, under the settings `own` sets. It is
    /// bound with the clock's instant [§6.8 GR3] and the current default
    /// displacement, parsed when it was set (`settings/zone.rs`).
    pub(super) fn begin(&self, st: &State, own: &Own) {
        let zone = own.zone().unwrap_or_else(|| self.original(st));
        self.now.set(Now { utc: utc_of_unix(st.clock.now()), zone });
    }

    /// The session's original displacement, the database's in `st` if
    /// this is its first statement.
    fn original(&self, st: &State) -> i16 {
        if let Some(zone) = self.original.get() {
            return zone;
        }
        let zone = st.settings.zone();
        self.original.set(Some(zone));
        zone
    }
}
