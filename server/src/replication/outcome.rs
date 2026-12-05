//! \[EXTENSION\] The outcome of a member's latest owner recovery, kept
//! beside its request and shown in SQL (RULES.md D3270 to D3276). The
//! request is removed once done or dropped (`owner.rs`), so the outcome
//! is kept apart from it, in `owner-recovery-outcome`, written whole as
//! the request is (`staged.rs`). `turboreld user recover` writes it
//! STAGED as it stages the request. The node writes it ASKED as it first
//! asks the primary, and RECOVERED or SUPERSEDED, with when it ended,
//! before it removes the request, so a crash between leaves the request,
//! which is decided again. A later recovery staged replaces it.
//!
//! INFORMATION_SCHEMA.OWNER_RECOVERY shows it, a row or none, to the
//! owner, to a holder of REPLICATION_ADMIN and to a user granted the role
//! MONITOR, and to no other user. It holds no password
//! or verifier. Only the member that staged the recovery decides its
//! outcome, so only it shows a row.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use turborel::bytes::{Put, Reader};
use turborel::catalog::ColumnDesc;
use turborel::clock::{Clock, SystemClock};
use turborel::disk::io::FileSystem;
use turborel::error::Result;
use turborel::storage::Row;
use turborel::system::{Seen, SystemTable};
use turborel::value::Value;
use turborel::value::datetime::utc_of_unix;

use super::staged;
use crate::shown::{count, text, time, time_column};

/// \[DESIGN\] The outcome's file, in a member's directory. It is the
/// node's own, so an export leaves it behind (RULES.md D3510).
pub use turborel::db::export::OUTCOME_FILE;
/// \[DESIGN\] Its format, its first byte. It stays 1, changed in place.
const FORMAT: u8 = 1;
/// What its fields are called in errors.
const NAMED: &str = "owner recovery outcome";
/// \[DESIGN\] The longest state's name, SUPERSEDED.
const STATE_LENGTH: u32 = 10;

/// \[EXTENSION\] Where an owner recovery stands (RULES.md D3271).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Staged on the stopped member, its node not yet run.
    Staged,
    /// Asked of the group's primary, the owner's verifier noted.
    Asked,
    /// The member's database holds the new verifier, logged by the group.
    Recovered,
    /// The owner's verifier was changed past the one noted, and the
    /// request dropped.
    Superseded,
}

impl State {
    /// Its name, as shown.
    pub fn name(self) -> &'static str {
        match self {
            State::Staged => "STAGED",
            State::Asked => "ASKED",
            State::Recovered => "RECOVERED",
            State::Superseded => "SUPERSEDED",
        }
    }

    /// Its byte in the file.
    fn code(self) -> u8 {
        match self {
            State::Staged => 0,
            State::Asked => 1,
            State::Recovered => 2,
            State::Superseded => 3,
        }
    }

    /// The state of byte `code`, if one is.
    fn of(code: u8) -> Option<State> {
        [State::Staged, State::Asked, State::Recovered, State::Superseded].into_iter().find(|s| s.code() == code)
    }
}

/// \[EXTENSION\] The outcome of an owner recovery (RULES.md D3271).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// Where it stands.
    pub state: State,
    /// When it was staged, in microseconds from 1970, if known.
    pub staged: Option<i64>,
    /// When it was recovered or superseded.
    pub ended: Option<i64>,
    /// Of one recovered, the position of the group's log the member's
    /// database had applied as it first held the new verifier, the record
    /// of it at or before.
    pub lsn: Option<u64>,
}

/// The time now, in microseconds from 1970.
pub fn now() -> i64 {
    SystemClock.now()
}

impl Outcome {
    /// One just staged.
    #[must_use]
    pub fn staged_now() -> Outcome {
        Outcome { state: State::Staged, staged: Some(now()), ended: None, lsn: None }
    }

    /// It moved on to `state`, ended now if `state` ends it, at `lsn`.
    #[must_use]
    pub fn moved(self, state: State, lsn: Option<u64>) -> Outcome {
        let ended = matches!(state, State::Recovered | State::Superseded).then(now);
        Outcome { state, ended, lsn, ..self }
    }

    /// As the file holds it, its format, its state, then each field's
    /// flag and, if set, the field.
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![FORMAT, self.state.code()];
        for time in [self.staged, self.ended] {
            out.put_u8(u8::from(time.is_some()));
            if let Some(t) = time {
                out.put_i128(i128::from(t));
            }
        }
        out.put_u8(u8::from(self.lsn.is_some()));
        if let Some(at) = self.lsn {
            out.put_u64(at);
        }
        out
    }

    /// As `encode` wrote it.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is malformed or of another format.
    fn decode(bytes: &[u8]) -> Result<Outcome> {
        let mut r = Reader::new(bytes, NAMED);
        if r.u8()? != FORMAT {
            return Err(r.corrupt("it is of no format known"));
        }
        let state = State::of(r.u8()?).ok_or_else(|| r.corrupt("its state is none known"))?;
        let staged = time_of(&mut r)?;
        let ended = time_of(&mut r)?;
        let lsn = if flag(&mut r)? { Some(r.u64()?) } else { None };
        r.finish()?;
        Ok(Outcome { state, staged, ended, lsn })
    }
}

/// A flag of `r`, 0 or 1.
fn flag(r: &mut Reader<'_>) -> Result<bool> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(r.corrupt("its flag is neither 0 nor 1")),
    }
}

/// A time of `r`, if its flag is set.
fn time_of(r: &mut Reader<'_>) -> Result<Option<i64>> {
    if !flag(r)? {
        return Ok(None);
    }
    let wide = r.i128()?;
    i64::try_from(wide).map(Some).map_err(|_| r.corrupt("its time is out of range"))
}

/// \[DESIGN\] Writes `outcome` in `dir`, whole or not at all.
///
/// # Errors
///
/// SQLCODE -915 if it cannot be written.
pub fn keep(fs: &Arc<dyn FileSystem>, dir: &Path, outcome: &Outcome) -> Result<()> {
    staged::write(fs, dir, (OUTCOME_FILE, &outcome.encode()))
}

/// \[DESIGN\] The outcome kept in `dir`, if any.
///
/// # Errors
///
/// SQLCODE -915 if it cannot be read, and -916 if it is malformed.
pub fn kept(fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<Option<Outcome>> {
    staged::read(fs, dir, OUTCOME_FILE)?.map(|bytes| Outcome::decode(&bytes)).transpose()
}

/// \[EXTENSION\] The node's outcome as shown, kept in its file too.
#[derive(Default)]
pub struct Shown(Mutex<Option<Outcome>>);

impl Shown {
    /// Showing `outcome`.
    pub fn of(outcome: Option<Outcome>) -> Shown {
        Shown(Mutex::new(outcome))
    }

    /// What it shows.
    pub fn get(&self) -> Option<Outcome> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `outcome` in `dir`, then shows it.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot be written, and it shows what it did.
    pub fn set(&self, (fs, dir): (&Arc<dyn FileSystem>, &Path), outcome: Outcome) -> Result<()> {
        keep(fs, dir, &outcome)?;
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
        Ok(())
    }
}

/// \[EXTENSION\] INFORMATION_SCHEMA.OWNER_RECOVERY (RULES.md D3274).
pub struct OwnerRecovery(pub(super) Arc<Shown>);

impl SystemTable for OwnerRecovery {
    fn name(&self) -> &'static str {
        "OWNER_RECOVERY"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            text("STATE", STATE_LENGTH, true),
            time_column("STAGED_AT"),
            time_column("ENDED_AT"),
            crate::shown::counted_or_null("RECOVERED_LSN"),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if !seen.administers_replication() && !seen.may_monitor() {
            return Ok(Vec::new());
        }
        let at = |t: Option<i64>| t.map_or(Value::Null, |t| time(utc_of_unix(t)));
        Ok(self
            .0
            .get()
            .map(|o| vec![Value::Char(o.state.name().into()), at(o.staged), at(o.ended), o.lsn.map_or(Value::Null, count)])
            .into_iter()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D3272. An outcome reads back as written,
    /// in each state, with its fields set and not, and one of another
    /// format, of a state none knows, of a flag neither 0 nor 1 or cut short
    /// is refused as corrupt.
    #[test]
    fn an_outcome_reads_back() {
        let staged = Outcome { state: State::Staged, staged: None, ended: None, lsn: None };
        let recovered = Outcome { state: State::Recovered, staged: Some(1), ended: Some(-2), lsn: Some(7) };
        for state in [State::Asked, State::Superseded] {
            let o = Outcome { state, ..recovered };
            assert_eq!(Outcome::decode(&o.encode()).unwrap(), o);
        }
        assert_eq!(Outcome::decode(&staged.encode()).unwrap(), staged);
        assert_eq!(Outcome::decode(&recovered.encode()).unwrap(), recovered);
        let mut other = recovered.encode();
        other[0] = 2;
        let mut unknown = recovered.encode();
        unknown[1] = 4;
        let mut flagged = recovered.encode();
        flagged[2] = 2;
        let mut short = recovered.encode();
        short.pop();
        for bytes in [other, unknown, flagged, short] {
            assert_eq!(Outcome::decode(&bytes).unwrap_err().sqlcode(), -916_i32);
        }
    }

    /// Verifies: [DESIGN] RULES.md D3271. An outcome moved to RECOVERED or
    /// SUPERSEDED is ended now, keeping when it was staged; one moved to
    /// ASKED is not ended. Each state has its name.
    #[test]
    fn an_outcome_moves_on() {
        let staged = Outcome::staged_now();
        let asked = staged.moved(State::Asked, None);
        assert_eq!((asked.ended, asked.staged), (None, staged.staged));
        let recovered = asked.moved(State::Recovered, Some(9));
        assert!(recovered.ended.is_some_and(|e| e >= staged.staged.unwrap()));
        assert_eq!((recovered.lsn, recovered.staged), (Some(9), staged.staged));
        let names: Vec<_> = [State::Staged, State::Asked, State::Recovered, State::Superseded].map(State::name).into();
        assert_eq!(names, ["STAGED", "ASKED", "RECOVERED", "SUPERSEDED"]);
    }
}
