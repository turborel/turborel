//! \[DESIGN\] The clock and time zone of a statement's datetimes [ISO/IEC
//! 9075:1992 §4.5.1, §6.8]. It holds the clock the database reads
//! (`clock.rs`), and the instant and displacement a statement is bound
//! with.

use std::sync::Arc;

use super::{Database, State};
use crate::clock::Clock;
use crate::error::Result;
use crate::settings::{Own, SESSION_TIME_ZONE};
use crate::value::Value;
use crate::value::datetime::{Now, displacement_of, utc_of_unix};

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
    /// instant, and the time zone displacement SESSION.TIME_ZONE gives.
    /// Every statement asks, so its octets are read as they are, a
    /// displacement being ASCII, not shown to be UTF-8 first.
    pub(crate) fn now(&self, own: &Own) -> Now {
        let zone = if let Value::Char(s) = self.settings.effective(SESSION_TIME_ZONE, own).0 {
            displacement_of(s.as_bytes()).unwrap_or(0)
        } else {
            0
        };
        Now { utc: utc_of_unix(self.clock.now()), zone }
    }
}
