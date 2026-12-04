//! \[EXTENSION\] What a user's log record makes of the user with its
//! verifier (RULES.md D2791, D2793 to D2795). A user created owns the
//! database if it is the first, and takes its limits, how it signs in and
//! its default role, all in the one record that makes it. A user given a
//! new way of signing in takes it in the record of its new verifier. So no
//! log a crash or a view change cuts holds a user without what its
//! statement gave it.

use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::log::record::Change;

use super::limits::put_limit_values;
use super::{CutoffChange, SignIn, UserLimits, Users};

/// Its verifier is kept.
const VERIFIER: u8 = 1;
/// It owns the database (RULES.md D2791).
const OWNS: u8 = 2;
/// Its limits follow (RULES.md D2793).
const LIMITS: u8 = 4;
/// How it signs in follows (RULES.md D2793, D2794).
const SIGN_IN: u8 = 8;
/// Its default role follows (RULES.md D2793).
const ROLE: u8 = 16;

/// \[EXTENSION\] What a user's record gives it with its verifier, each
/// none of a record that gives it nothing so (RULES.md D2793). A record of
/// an earlier build gives nothing but ownership, its limits, way of
/// signing in and default role each a record of its own after it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserMade {
    /// Whether it owns the database, as its first user (RULES.md D2791).
    pub owns: bool,
    /// Its limits, given only to a user created.
    pub limits: UserLimits,
    /// How it signs in, if the record gives it a way.
    pub sign_in: Option<SignIn>,
    /// Its default role, given only to a user created.
    pub role: Option<String>,
    /// What it does to the user's certificate cutoff, of bits 5 and 6,
    /// written last (RULES.md D3022).
    pub cutoff: CutoffChange,
}

/// Writes a user's name, which of a verifier and of what `made` gives
/// follow, and then each of them that does (RULES.md D2795).
pub(crate) fn put_user(out: &mut Vec<u8>, name: &str, verifier: Option<&[u8]>, made: &UserMade) {
    out.put_str(name);
    let flags = [
        (verifier.is_some(), VERIFIER),
        (made.owns, OWNS),
        (!made.limits.is_none(), LIMITS),
        (made.sign_in.is_some(), SIGN_IN),
        (made.role.is_some(), ROLE),
    ];
    out.put_u8(flags.iter().filter(|(set, _)| *set).fold(made.cutoff.flag(), |all, (_, bit)| all | bit));
    if let Some(verifier) = verifier {
        out.put_bytes(verifier);
    }
    if !made.limits.is_none() {
        put_limit_values(out, &made.limits);
    }
    if let Some(way) = made.sign_in {
        out.put_u8(way.tag());
    }
    if let Some(role) = &made.role {
        out.put_str(role);
    }
    made.cutoff.put(out);
}

/// What `put_user` wrote, as a change. A record of no verifier drops its
/// user and gives it nothing (RULES.md D2795).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon, name a flag no record sets, or
/// give a user dropped something.
pub(crate) fn user_change(r: &mut Reader<'_>) -> Result<Change> {
    let name = r.str()?;
    let flags = r.u8()?;
    if flags & !(VERIFIER | OWNS | LIMITS | SIGN_IN | ROLE | CutoffChange::FLAGS) != 0 || (flags & VERIFIER == 0 && flags != 0) {
        return Err(r.corrupt(&format!("a record of user {name} has the flags {flags}")));
    }
    let verifier = if flags & VERIFIER != 0 { Some(r.bytes()?.to_vec()) } else { None };
    let limits = if flags & LIMITS != 0 { super::limits::limits(r)? } else { UserLimits::default() };
    let sign_in = if flags & SIGN_IN != 0 {
        let tag = r.u8()?;
        Some(SignIn::of_tag(r, tag)?)
    } else {
        None
    };
    let role = if flags & ROLE != 0 { Some(r.str()?) } else { None };
    let cutoff = CutoffChange::read(r, flags)?;
    Ok(Change::User { name, verifier, made: UserMade { owns: flags & OWNS != 0, limits, sign_in, role, cutoff } })
}

impl Users {
    /// Sets `name`'s verifier as `replay_user` does, and gives it what
    /// `made` gives (RULES.md D2791, D2793). It owns the database if
    /// `made` says so. A user created with no owner yet owns it too. That
    /// is a log written before the first user's record named its
    /// ownership, cut between that record and the owner's that followed
    /// it, so it holds no users and no owner either.
    pub(crate) fn replay_created(&mut self, name: &str, verifier: Option<Vec<u8>>, made: &UserMade) {
        let created = verifier.is_some();
        self.replay_user(name, verifier);
        if made.owns || (created && self.owner.is_none()) {
            self.replay_owner(name);
        }
        if !made.limits.is_none() {
            self.replay_limits(name, made.limits);
        }
        if made.sign_in.is_some() {
            self.replay_sign_in(name, made.sign_in);
        }
        if made.role.is_some() {
            self.replay_default_role(name, made.role.as_deref());
        }
        self.replay_cutoff(name, made.cutoff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    /// The change the bytes of a user's record of `flags` and `rest`
    /// after them read as, or the code they are refused with.
    fn read(flags: u8, rest: &[u8]) -> std::result::Result<Change, Code> {
        let mut bytes = Vec::new();
        bytes.put_str("ANN");
        bytes.push(flags);
        bytes.extend_from_slice(rest);
        user_change(&mut Reader::new(&bytes, "log record")).map_err(|e| e.code)
    }

    /// Verifies: [DESIGN] RULES.md D2795. A user's record names in its
    /// flags what follows its name. A record of an earlier build, its
    /// verifier alone or that and its ownership, reads as it was written,
    /// giving nothing more. A record of no verifier that gives anything,
    /// and a flag no record sets, are refused as corrupt (SQLCODE -916).
    #[test]
    fn a_users_flags_say_what_its_record_gives() {
        let mut verifier = Vec::new();
        verifier.put_bytes(b"v");
        let owner = UserMade { owns: true, ..UserMade::default() };
        assert!(matches!(read(VERIFIER, &verifier), Ok(Change::User { made, .. }) if made == UserMade::default()));
        assert!(matches!(read(VERIFIER | OWNS, &verifier), Ok(Change::User { made, .. }) if made == owner));
        assert!(matches!(read(0, &[]), Ok(Change::User { verifier: None, .. })));
        for flags in [OWNS, SIGN_IN, ROLE, LIMITS, 32, VERIFIER | 128, 128] {
            assert_eq!(read(flags, &verifier).err(), Some(Code::Corrupt), "flags {flags}");
        }
    }
}
