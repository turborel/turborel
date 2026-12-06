//! \[DESIGN\] [ISO/IEC 9075-2:2023 §4.45.2, §19.4 GR1] The time zone
//! displacement every statement is bound with, parsed as SESSION.TIME_ZONE
//! is set, not as each statement begins (RULES.md D3861). A session's own
//! value, its current default displacement, is parsed as it sets it. The
//! database's is parsed once by a session, as its first statement begins,
//! as the session's original displacement (`db/clock.rs`).

use super::{Key, Own, SESSION_TIME_ZONE, Settings};
use crate::value::Value;
use crate::value::datetime::displacement_of;

/// The displacement `value` of SESSION.TIME_ZONE writes, in minutes. It is
/// 0 of a value that writes none, which a value accepted never is. A
/// displacement is ASCII, so the octets are read as they are.
fn zone_of(value: &Value) -> i16 {
    if let Value::Char(s) = value { displacement_of(s.as_bytes()).unwrap_or(0) } else { 0 }
}

impl Own {
    /// Its displacement, if it set SESSION.TIME_ZONE.
    pub fn zone(&self) -> Option<i16> {
        self.2
    }

    /// Its value of `key` was set or taken away, so its displacement is
    /// parsed again if `key` is SESSION.TIME_ZONE.
    pub(super) fn zone_set(&mut self, key: Key) {
        if key == SESSION_TIME_ZONE {
            self.2 = self.get(key).map(zone_of);
        }
    }
}

impl Settings {
    /// The database's displacement, as a session that set none reads it.
    pub fn zone(&self) -> i16 {
        zone_of(self.get(SESSION_TIME_ZONE))
    }
}
