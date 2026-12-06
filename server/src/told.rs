//! \[DESIGN\] What the server tells of itself (RULES.md D40, D42), through
//! the database it serves (`Database::tell`). Each failed login is told,
//! as an audit of who tried to connect. So is each a Hello's refusal ends
//! before any authenticator runs, and it is slowed as the others are by its
//! address's failures (`logins.rs`). What may come in floods, failed
//! accepts and connections refused, is counted and told at most once in
//! `QUIET`, so a flood does not flood the log.
//!
//! \[EXTENSION\] Each client whose authentication succeeds is told too, as the event
//! `login`, while the node setting SERVER.LOGIN_EVENTS is ON (RULES.md
//! D3571). It is OFF by default, as a busy server's logins would fill the
//! log. It is the node's, as which logins are audited is the operator's
//! choice for the node, not the database's for every replica. It is read
//! as each login completes, so a change holds for the logins after.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::SqlError;
use turborel::settings::{Definition, Effect, Kind, OFF, ON, SWITCHES, SeenBy};
use turborel::value::Value;

use crate::auth::{Authenticator, Exchange, Peer, Step};

/// \[EXTENSION\] Whether each client whose authentication succeeds is told, ON or OFF
/// (RULES.md D3571).
pub const LOGIN_EVENTS: &str = "SERVER.LOGIN_EVENTS";

/// \[EXTENSION\] The setting `LOGIN_EVENTS`, the node's, OFF by default.
pub(crate) fn definition() -> Definition {
    Definition {
        name: LOGIN_EVENTS.into(),
        kind: Kind::Choice(SWITCHES),
        default: Value::Char(OFF.into()),
        per_session: false,
        node: true,
        effect: Effect::Connection,
        doc: "Whether each client whose authentication succeeds is told as the event login, with its user, peer and mechanism (ON), or only the logins refused are told (OFF). It is the node's, given by --set or the configuration file, and holds for the logins after a change.".into(),
        seen_by: SeenBy::Everyone,
    }
}

/// \[DESIGN\] How long after telling of a flood the next is told, as the
/// database's own `FilesReopened` and `CheckpointOverdue` are. It is fixed,
/// not a setting (RULES.md D36), because it is how often the diagnostics
/// hear of one trouble, not a pace of work, the database's one such time
/// (`diagnostics::TOLD_EVERY`).
pub(crate) const QUIET: Duration = turborel::diagnostics::TOLD_EVERY;

/// \[DESIGN\] Occurrences counted, told at most once in `QUIET`. The first is
/// told at once, and the rest with the first after `QUIET` has passed.
#[derive(Default)]
pub(crate) struct Throttle {
    /// Occurrences not yet told.
    count: AtomicU64,
    /// When last told.
    told: Mutex<Option<Instant>>,
}

impl Throttle {
    /// One more, at `now`. It returns the occurrences to tell of, this among
    /// them, if it is time to.
    pub(crate) fn one(&self, now: Instant) -> Option<u64> {
        self.count.fetch_add(1, Ordering::Relaxed);
        // Only an instant is kept, so a lock a panic poisoned is whole.
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        let due = told.is_none_or(|at| now.saturating_duration_since(at) >= QUIET);
        due.then(|| {
            *told = Some(now);
            self.count.swap(0, Ordering::Relaxed)
        })
    }
}

/// Tells of a login `why` refused before any authenticator ran. It was a
/// Hello of a protocol version not served, of a user name that is no
/// identifier, of a mechanism not served, or of a database not served, told
/// to the default's sink (RULES.md D1550). It tells the user as the Hello
/// names it, read as an `<identifier>` if it is one, the peer, and the
/// mechanism named.
pub(crate) fn hello_refused(db: &Database, (user, peer, mechanism): (&str, &Peer, &str), why: &SqlError) {
    let user = turborel::lexer::authorization_identifier(user).unwrap_or_else(|_| user.to_owned());
    db.tell(&Event::LoginFailed { user, peer: peer.name(), mechanism: mechanism.to_owned(), message: why.msg.clone() });
}

/// \[DESIGN\] An authenticator whose refusals are told. It tells the user
/// named, the peer, the mechanism and why, never what was proved by.
pub(crate) struct Told {
    pub(crate) inner: std::sync::Arc<dyn Authenticator>,
    pub(crate) db: Database,
}

impl Authenticator for Told {
    fn mechanism(&self) -> &'static str {
        self.inner.mechanism()
    }

    fn begin(&self, user: &str, peer: &Peer) -> Box<dyn Exchange> {
        let login = Login { user: user.to_owned(), peer: peer.name(), mechanism: self.inner.mechanism() };
        Box::new(Watched { inner: self.inner.begin(user, peer), db: self.db.clone(), login })
    }
}

/// Who is logging in, to tell if refused.
struct Login {
    user: String,
    peer: String,
    mechanism: &'static str,
}

/// An exchange whose refusal is told.
struct Watched {
    inner: Box<dyn Exchange>,
    db: Database,
    login: Login,
}

impl Exchange for Watched {
    fn step(&mut self, input: &[u8]) -> Step {
        let step = self.inner.step(input);
        let Login { peer, mechanism, .. } = &self.login;
        match &step {
            Step::Refuse(why) | Step::Superseded(why) => {
                let (user, peer, mechanism) = (self.login.user.clone(), peer.clone(), (*mechanism).to_owned());
                self.db.tell(&Event::LoginFailed { user, peer, mechanism, message: why.clone() });
            }
            // [EXTENSION] The user it logged in as, which the exchange
            // settled (RULES.md D3571).
            Step::Accept(user) => {
                if crate::settings::text(&self.db, LOGIN_EVENTS) == ON {
                    self.db.tell(&Event::Login { user: user.clone(), peer: peer.clone(), mechanism: (*mechanism).to_owned() });
                }
            }
            Step::Challenge(_) => {}
        }
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D40. The first occurrence is told at
    /// once. Those within `QUIET` after are counted, not told. The first
    /// after it is told with them all. Then it is quiet again.
    #[test]
    fn a_flood_is_told_once_a_minute() {
        let throttle = Throttle::default();
        let start = Instant::now();
        let at = |seconds: u64| start.checked_add(Duration::from_secs(seconds)).unwrap();
        assert_eq!(throttle.one(at(0)), Some(1_u64));
        assert_eq!(throttle.one(at(1)), None);
        assert_eq!(throttle.one(at(59)), None);
        assert_eq!(throttle.one(at(60)), Some(3_u64));
        assert_eq!(throttle.one(at(61)), None);
        assert_eq!(throttle.one(at(200)), Some(2_u64));
    }

    /// Verifies: [DESIGN] RULES.md D40, D43. An authenticator told of is of
    /// its mechanism still, and steps as it does, with its acceptances
    /// untold.
    #[test]
    fn an_authenticator_told_of_is_itself() {
        let told = Told { inner: std::sync::Arc::new(crate::auth::Trust), db: Database::new() };
        assert_eq!(told.mechanism(), crate::auth::TRUST);
        assert_eq!(told.begin("X", &Peer::local()).step(b""), Step::Accept("X".into()));
    }
}
