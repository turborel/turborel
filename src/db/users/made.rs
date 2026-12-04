//! \[EXTENSION\] What a user's log record makes of the user with its
//! verifier (RULES.md D2791, D2793 to D2797). A user created owns the
//! database if it is the first, and takes its limits, how it signs in and
//! its default role, all in the one record that makes it. A user given a
//! new way of signing in takes it in the record of its new verifier, and
//! one given new limits and a new default role by one statement takes
//! them in a record of the verifier it has. So no log a crash or a view
//! change cuts holds a user without what its statement gave it.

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
/// Its default role is taken away (RULES.md D2797).
const NO_ROLE: u8 = 32;

/// \[EXTENSION\] What a user's record does to its default role (RULES.md
/// D2793, D2797).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RoleMade {
    /// Nothing, so a user created has none and another keeps its own.
    #[default]
    Kept,
    /// It is the role named.
    To(String),
    /// It is taken away, so the user has none.
    Taken,
}

/// \[EXTENSION\] What a user's record gives it with its verifier, each
/// none of a record that gives it nothing so (RULES.md D2793, D2796). A
/// record of an earlier build gives nothing but ownership, its limits, way
/// of signing in and default role each a record of its own after it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserMade {
    /// Whether it owns the database, as its first user (RULES.md D2791).
    pub owns: bool,
    /// Its limits, if the record sets them, none of each taken away.
    pub limits: Option<UserLimits>,
    /// How it signs in, if the record gives it a way.
    pub sign_in: Option<SignIn>,
    /// What the record does to its default role.
    pub role: RoleMade,
    /// What it does to the user's certificate cutoff, of bits 6 and 7,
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
        (made.limits.is_some(), LIMITS),
        (made.sign_in.is_some(), SIGN_IN),
        (matches!(made.role, RoleMade::To(_)), ROLE),
        (made.role == RoleMade::Taken, NO_ROLE),
    ];
    out.put_u8(flags.iter().filter(|(set, _)| *set).fold(made.cutoff.flag(), |all, (_, bit)| all | bit));
    if let Some(verifier) = verifier {
        out.put_bytes(verifier);
    }
    if let Some(limits) = &made.limits {
        put_limit_values(out, limits);
    }
    if let Some(way) = made.sign_in {
        out.put_u8(way.tag());
    }
    if let RoleMade::To(role) = &made.role {
        out.put_str(role);
    }
    made.cutoff.put(out);
}

/// What `put_user` wrote, as a change. A record of no verifier drops its
/// user and gives it nothing (RULES.md D2795).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon, give a user dropped
/// something, both name a default role and take it away (RULES.md D2797),
/// or both set and take away a cutoff (RULES.md D3022). Every bit of the
/// flags is one a record sets.
pub(crate) fn user_change(r: &mut Reader<'_>) -> Result<Change> {
    let name = r.str()?;
    let flags = r.u8()?;
    if (flags & VERIFIER == 0 && flags != 0) || flags & (ROLE | NO_ROLE) == ROLE | NO_ROLE {
        return Err(r.corrupt(&format!("a record of user {name} has the flags {flags}")));
    }
    let verifier = if flags & VERIFIER != 0 { Some(r.bytes()?.to_vec()) } else { None };
    let limits = if flags & LIMITS != 0 { Some(super::limits::limits(r)?) } else { None };
    let sign_in = if flags & SIGN_IN != 0 {
        let tag = r.u8()?;
        Some(SignIn::of_tag(r, tag)?)
    } else {
        None
    };
    let role = match (flags & ROLE != 0, flags & NO_ROLE != 0) {
        (true, _) => RoleMade::To(r.str()?),
        (false, true) => RoleMade::Taken,
        (false, false) => RoleMade::Kept,
    };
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
        if let Some(limits) = made.limits {
            self.replay_limits(name, limits);
        }
        if made.sign_in.is_some() {
            self.replay_sign_in(name, made.sign_in);
        }
        match &made.role {
            RoleMade::Kept => {}
            RoleMade::To(role) => self.replay_default_role(name, Some(role)),
            RoleMade::Taken => self.replay_default_role(name, None),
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
    /// giving nothing more. A record taking its default role away reads so
    /// (RULES.md D2797). A record of no verifier that gives anything, and
    /// one that both names a default role and takes it away, are refused as
    /// corrupt (SQLCODE -916).
    #[test]
    fn a_users_flags_say_what_its_record_gives() {
        let mut verifier = Vec::new();
        verifier.put_bytes(b"v");
        let owner = UserMade { owns: true, ..UserMade::default() };
        let taken = UserMade { role: RoleMade::Taken, ..UserMade::default() };
        assert!(matches!(read(VERIFIER, &verifier), Ok(Change::User { made, .. }) if made == UserMade::default()));
        assert!(matches!(read(VERIFIER | OWNS, &verifier), Ok(Change::User { made, .. }) if made == owner));
        assert!(matches!(read(VERIFIER | NO_ROLE, &verifier), Ok(Change::User { made, .. }) if made == taken));
        assert!(matches!(read(0, &[]), Ok(Change::User { verifier: None, .. })));
        let mut both = verifier.clone();
        both.put_str("R");
        assert_eq!(read(VERIFIER | ROLE | NO_ROLE, &both).err(), Some(Code::Corrupt));
        for flags in [OWNS, SIGN_IN, ROLE, LIMITS, NO_ROLE, 64, 128] {
            assert_eq!(read(flags, &verifier).err(), Some(Code::Corrupt), "flags {flags}");
        }
    }

    /// Verifies: [EXTENSION] RULES.md D2795, D2797, D3022. Every bit of a
    /// user's flags is one a record sets, so between them a record that
    /// gives all it may with a cutoff set, and one that takes the default
    /// role and the cutoff away, set all eight bits and read back as
    /// written.
    #[test]
    fn every_bit_of_a_users_flags_reads_back() {
        let all = UserMade {
            owns: true,
            limits: Some(UserLimits { connections: Some(1), statements: None, workers: Some(2) }),
            sign_in: Some(SignIn::Certificate),
            role: RoleMade::To("R".into()),
            cutoff: CutoffChange::Set(5),
        };
        let none = UserMade { role: RoleMade::Taken, cutoff: CutoffChange::Taken, ..all.clone() };
        for made in [all, none] {
            let mut bytes = Vec::new();
            put_user(&mut bytes, "ANN", Some(b"v"), &made);
            let read = user_change(&mut Reader::new(&bytes, "log record")).map_err(|e| e.code);
            assert!(matches!(read, Ok(Change::User { made: ref back, .. }) if *back == made), "{made:?}");
        }
    }

    /// Verifies: [DESIGN] RULES.md D2798. A user's record that drops it
    /// takes away its leave to create roles too, so a user of its name
    /// created later may create none. Regression test (R-TEST-7). The
    /// leave was taken away by a record of its own after the user's.
    #[test]
    fn a_user_dropped_may_create_roles_no_more() {
        let mut users = Users::default();
        let made = UserMade::default();
        users.replay_created("ANN", Some(b"a".to_vec()), &made);
        users.replay_created("BOB", Some(b"b".to_vec()), &made);
        users.replay_creator("BOB", true);
        users.replay_created("BOB", None, &made);
        users.replay_created("BOB", Some(b"b".to_vec()), &made);
        assert!(!users.creates_roles("BOB"));
    }
}
