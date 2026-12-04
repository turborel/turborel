//! \[EXTENSION\] A user's certificate cutoff (RULES.md D3020 to D3024). A
//! certificate a client presents signs its user in only if it was issued
//! at or after the cutoff the user keeps, if it keeps one, by the
//! certificate's notBefore [RFC 5280 §4.1.2.5]. So once a certificate is
//! lost or its key leaks, ALTER USER ... REFUSE CERTIFICATES ISSUED BEFORE
//! CURRENT_TIMESTAMP refuses every certificate of the user issued until
//! then, and only those issued after sign it in.
//!
//! The cutoff is kept in the user's entry, an instant in microseconds from
//! the Unix epoch, and logged as an alter of the user. That is the user's
//! record, its verifier as it was, with a flag saying a cutoff follows or
//! is taken away (D3022). So it is replayed, reaches every replica and survives a
//! restart as the user does. A checkpoint's image keeps the cutoffs at its
//! end, after the default roles, so an older image reads whole with none.

use std::sync::Arc;

use super::{Act, Asker, Database, State, Users, refused};
use crate::ast::CutoffTime;
use crate::bytes::{Put, Reader, count_of};
use crate::db::Session;
use crate::db::backup::unix_micros_of;
use crate::diagnostics::Event;
use crate::error::Result;
use crate::log::record::Change;
use crate::value::datetime::MICROS_PER_SECOND;

/// The flag of a user's record whose cutoff follows its verifier, its bit 5
/// (RULES.md D3022).
const CUTOFF_SET: u8 = 32;
/// The flag of a user's record that takes its cutoff away, its bit 6.
const CUTOFF_TAKEN: u8 = 64;

/// \[EXTENSION\] What a user's log record does to its certificate cutoff
/// (RULES.md D3022).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CutoffChange {
    /// Nothing done, of a record that creates or drops the user or gives
    /// it a new verifier, whose cutoff stays as it is.
    #[default]
    Kept,
    /// The cutoff set to this instant, in microseconds from the Unix epoch.
    Set(i64),
    /// The cutoff taken away.
    Taken,
}

impl CutoffChange {
    /// The flags of a user's record that say what it does to the cutoff.
    pub(crate) const FLAGS: u8 = CUTOFF_SET | CUTOFF_TAKEN;

    /// The flag of a user's record of it, none of `Kept`.
    pub(crate) fn flag(self) -> u8 {
        match self {
            CutoffChange::Kept => 0,
            CutoffChange::Set(_) => CUTOFF_SET,
            CutoffChange::Taken => CUTOFF_TAKEN,
        }
    }

    /// Writes the cutoff a record of `Set` keeps after its verifier.
    pub(crate) fn put(self, out: &mut Vec<u8>) {
        if let CutoffChange::Set(micros) = self {
            out.put_u64(micros.cast_unsigned());
        }
    }

    /// What a user's record of `flags` does to the cutoff, read by `r`
    /// after its verifier.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the bytes end too soon, or the flags both set and
    /// take away the cutoff.
    pub(crate) fn read(r: &mut Reader<'_>, flags: u8) -> Result<CutoffChange> {
        match (flags & CUTOFF_SET != 0, flags & CUTOFF_TAKEN != 0) {
            (false, false) => Ok(CutoffChange::Kept),
            (true, false) => Ok(CutoffChange::Set(r.u64()?.cast_signed())),
            (false, true) => Ok(CutoffChange::Taken),
            (true, true) => Err(r.corrupt(&format!("a record of a user both sets and takes away its cutoff, of the flags {flags}"))),
        }
    }
}

/// Writes each user's cutoff, as a checkpoint's image keeps them at its
/// end. That is their count, then each user's name and its cutoff.
pub(crate) fn put_cutoffs(out: &mut Vec<u8>, cutoffs: &[(String, i64)]) {
    out.put_u32(count_of(cutoffs.len()));
    for (user, micros) in cutoffs {
        out.put_str(user);
        out.put_u64(micros.cast_unsigned());
    }
}

/// The cutoffs `put_cutoffs` wrote, or none of an older image that ends
/// before them (RULES.md D3022).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon.
pub(crate) fn cutoffs(r: &mut Reader<'_>) -> Result<Vec<(String, i64)>> {
    if r.at_end() {
        return Ok(Vec::new());
    }
    (0..r.u32()?).map(|_| Ok((r.str()?, r.u64()?.cast_signed()))).collect()
}

impl Users {
    /// The cutoff of the user `name`, if it keeps one.
    pub(crate) fn cutoff_of(&self, name: &str) -> Option<i64> {
        self.cutoffs.get(name).copied()
    }

    /// The users that keep a cutoff, and their cutoffs, in order of name.
    pub(crate) fn all_cutoffs(&self) -> impl Iterator<Item = (&String, &i64)> {
        self.cutoffs.iter()
    }

    /// Sets `name`'s verifier and owner as `replay_created` does, then does
    /// `cutoff` to its cutoff, as a user's log record says (RULES.md D2791,
    /// D3022).
    pub(crate) fn replay_altered(&mut self, name: &str, verifier: Option<Vec<u8>>, owns: bool, cutoff: CutoffChange) {
        self.replay_created(name, verifier, owns);
        self.replay_cutoff(name, cutoff);
    }

    /// Does `change` to the cutoff of `name`, as a log record or an image
    /// says. The record was checked when it was made.
    pub(crate) fn replay_cutoff(&mut self, name: &str, change: CutoffChange) {
        match change {
            CutoffChange::Kept => {}
            CutoffChange::Set(micros) => {
                Arc::make_mut(&mut self.cutoffs).insert(name.to_owned(), micros);
            }
            CutoffChange::Taken => {
                Arc::make_mut(&mut self.cutoffs).remove(name);
            }
        }
    }

    /// \[EXTENSION\] RULES.md D3021. Whether a certificate of the user
    /// `name` issued at `issued`, its notBefore in seconds from the Unix
    /// epoch, is at or after the user's cutoff. It is of a user with none,
    /// and is not of one unread, none, while the user keeps one.
    fn issued_in_time(&self, name: &str, issued: Option<i64>) -> bool {
        let Some(cutoff) = self.cutoff_of(name) else { return true };
        issued.is_some_and(|seconds| seconds.saturating_mul(MICROS_PER_SECOND) >= cutoff)
    }
}

impl State {
    /// Sets the cutoff of the user `name` to `cutoff`, or with none takes
    /// it away, and logs it as an alter of the user, its verifier as it was
    /// (RULES.md D3022).
    fn define_cutoff(&mut self, name: &str, cutoff: Option<i64>) -> Result<()> {
        let Some(verifier) = self.users.verifiers.get(name).cloned() else {
            return Err(refused(&format!("there is no user {name}")));
        };
        let change = cutoff.map_or(CutoffChange::Taken, CutoffChange::Set);
        self.users.replay_altered(name, Some(verifier.clone()), false, change);
        self.log_definition(None, Change::User { name: name.to_owned(), verifier: Some(verifier), owns: false, cutoff: change })
    }
}

impl Database {
    /// \[EXTENSION\] Refuses each certificate of the user `name` issued
    /// before `cutoff`, microseconds from the Unix epoch, or with none
    /// takes the user's cutoff away, as ALTER USER ... REFUSE CERTIFICATES
    /// does (RULES.md D3020).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user; any error of the log.
    pub fn refuse_certificates_before(&self, name: &str, cutoff: Option<i64>) -> Result<()> {
        self.cutoff_as(Asker::Api, name, cutoff)
    }

    /// `refuse_certificates_before`, asked by `asker`, checked to manage
    /// the user in the same change (RULES.md D2743, D3024).
    fn cutoff_as(&self, asker: Asker<'_>, name: &str, cutoff: Option<i64>) -> Result<()> {
        self.change(|st| {
            st.may_manage(asker, name, Act::Change)?;
            st.define_cutoff(name, cutoff)
        })?;
        self.emit(&Event::UserChanged { name: name.to_owned(), dropped: false });
        Ok(())
    }

    /// \[EXTENSION\] The cutoff of the user `name`, microseconds from the
    /// Unix epoch, none if it keeps none or is no user (RULES.md D3020).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn certificate_cutoff(&self, name: &str) -> Result<Option<i64>> {
        Ok(self.snapshot()?.users.cutoff_of(name))
    }

    /// \[EXTENSION\] Whether a certificate of the user `name` whose
    /// notBefore is `issued`, seconds from the Unix epoch, was issued in
    /// time to sign it in: the user keeps no cutoff, or the certificate was
    /// issued at or after it. One whose notBefore could not be read, none,
    /// is in time only while the user keeps no cutoff (RULES.md D3021).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn certificate_issued_in_time(&self, name: &str, issued: Option<i64>) -> Result<bool> {
        Ok(self.snapshot()?.users.issued_in_time(name, issued))
    }
}

impl Session {
    /// ALTER USER `name` `<certificate cutoff>`, of `cutoff`, asked by
    /// `asker` (RULES.md D3020, D3021). A timestamp string is read in UTC
    /// unless it writes its zone, and CURRENT_TIMESTAMP is the database
    /// clock's instant as the statement runs.
    pub(super) fn cutoff_statement(&self, asker: Asker<'_>, name: &str, cutoff: Option<&CutoffTime>) -> Result<()> {
        let micros = match cutoff {
            None => None,
            Some(CutoffTime::Timestamp(text, at)) => Some(unix_micros_of(text, *at)?),
            Some(CutoffTime::Now) => Some(self.db.snapshot()?.clock.now()),
        };
        self.db.cutoff_as(asker, name, micros)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    /// Verifies: [EXTENSION] RULES.md D3022. What a user's record does to
    /// its cutoff is written and read back by its flags, a cutoff before
    /// the epoch among them, and an image's list of cutoffs reads back, or
    /// as none of an older image that ends before it. Flags that both set
    /// and take away the cutoff, and a cutoff cut short, are refused as
    /// corrupt (SQLCODE -916).
    #[test]
    fn a_cutoff_change_is_kept_by_its_flags() {
        for change in [CutoffChange::Kept, CutoffChange::Set(-7), CutoffChange::Set(i64::MAX), CutoffChange::Taken] {
            let mut out = Vec::new();
            change.put(&mut out);
            assert_eq!(CutoffChange::read(&mut Reader::new(&out, "user"), change.flag()).unwrap(), change);
        }
        assert_eq!(CutoffChange::FLAGS & 1, 0, "apart from the verifier's flag");
        let both = CutoffChange::read(&mut Reader::new(&[0; 8], "user"), CutoffChange::FLAGS);
        assert_eq!(both.unwrap_err().code, Code::Corrupt);
        assert_eq!(CutoffChange::read(&mut Reader::new(&[0; 7], "user"), CUTOFF_SET).unwrap_err().code, Code::Corrupt);
        let listed = vec![("ANN".to_owned(), 1_700_000_000_000_000), ("BOB".to_owned(), -1)];
        let mut out = Vec::new();
        put_cutoffs(&mut out, &listed);
        assert_eq!(cutoffs(&mut Reader::new(&out, "image")).unwrap(), listed);
        assert!(cutoffs(&mut Reader::new(&[], "image")).unwrap().is_empty(), "an older image");
    }

    /// Verifies: [EXTENSION] RULES.md D3021. A user with no cutoff takes a
    /// certificate issued at any time, and one whose notBefore could not
    /// be read. Once it keeps a cutoff, a certificate issued at the cutoff
    /// or after is in time, one issued a second before is not, and neither
    /// is one unread. A cutoff within a second refuses a certificate of
    /// that second. Taking the cutoff away, or a record that keeps it,
    /// leaves the user as it says.
    #[test]
    fn a_certificate_is_in_time_from_its_users_cutoff() {
        let mut users = Users::default();
        users.replay_user("ANN", Some(Vec::new()));
        assert!(users.issued_in_time("ANN", Some(0)) && users.issued_in_time("ANN", None), "no cutoff");
        users.replay_cutoff("ANN", CutoffChange::Set(1_800_000_000_000_000));
        let issued = [Some(1_800_000_000), Some(1_800_000_001), Some(1_799_999_999), None];
        let taken: Vec<bool> = issued.iter().map(|i| users.issued_in_time("ANN", *i)).collect();
        assert_eq!(taken, [true, true, false, false]);
        users.replay_cutoff("ANN", CutoffChange::Set(1_800_000_000_000_001));
        assert!(!users.issued_in_time("ANN", Some(1_800_000_000)), "issued in the second before the cutoff");
        users.replay_cutoff("ANN", CutoffChange::Kept);
        assert_eq!(users.cutoff_of("ANN"), Some(1_800_000_000_000_001));
        users.replay_cutoff("ANN", CutoffChange::Taken);
        assert!(users.cutoff_of("ANN").is_none() && users.issued_in_time("ANN", Some(0)));
    }
}
