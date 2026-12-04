//! \[EXTENSION\] How a user signs in (RULES.md D2730 to D2736). A user
//! signs in by PASSWORD, by CERTIFICATE, or by PASSWORD OR CERTIFICATE. A
//! user that signs in by certificate alone keeps no verifier, so every
//! mechanism of passwords finds none for it and refuses it as it refuses a
//! user not there (D2733). A user that signs in by password alone is never
//! signed into by a certificate, even one whose common name names it
//! (D2732).
//!
//! A user's way of signing in is kept with it, logged, checkpointed and so
//! replicated as its limits are. A user no record or image gives one, as
//! of a database made before there were any, signs in by password if it
//! has a verifier and by certificate if it has none (D2731). An image
//! keeps them at its end, so an older image without them reads whole.

use std::sync::Arc;

use super::{Act, Asker, Database, State, UserLimits, UserMade, Users, refused};
use crate::bytes::{Put, Reader, count_of};
use crate::error::Result;
use crate::log::record::Change;

/// \[EXTENSION\] How a user signs in (RULES.md D2730).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// PASSWORD, by a mechanism of passwords alone.
    Password,
    /// CERTIFICATE, by a certificate alone, with no verifier kept.
    Certificate,
    /// PASSWORD OR CERTIFICATE, by either.
    PasswordOrCertificate,
}

/// The byte a record or an image keeps of each way of signing in.
const PASSWORD_TAG: u8 = 1;
const CERTIFICATE_TAG: u8 = 2;
const EITHER_TAG: u8 = 3;

impl SignIn {
    /// The characters of the longest of its `words`, PASSWORD OR
    /// CERTIFICATE, the length of INFORMATION_SCHEMA.USERS' SIGN_IN.
    pub const LONGEST: u32 = 23;

    /// Whether a mechanism of passwords may sign the user in.
    pub fn by_password(self) -> bool {
        match self {
            SignIn::Password | SignIn::PasswordOrCertificate => true,
            SignIn::Certificate => false,
        }
    }

    /// Whether a certificate may sign the user in.
    pub fn by_certificate(self) -> bool {
        match self {
            SignIn::Certificate | SignIn::PasswordOrCertificate => true,
            SignIn::Password => false,
        }
    }

    /// Its words, as INFORMATION_SCHEMA.USERS shows them and SIGN IN BY
    /// writes them.
    pub fn words(self) -> &'static str {
        match self {
            SignIn::Password => "PASSWORD",
            SignIn::Certificate => "CERTIFICATE",
            SignIn::PasswordOrCertificate => "PASSWORD OR CERTIFICATE",
        }
    }

    /// \[EXTENSION\] RULES.md D2731. How a user with `verifier` signs in
    /// where nothing kept says: by password if it has a verifier, and by
    /// certificate if it has none.
    pub fn of_verifier(verifier: &[u8]) -> SignIn {
        if verifier.is_empty() { SignIn::Certificate } else { SignIn::Password }
    }

    /// The byte kept of it.
    pub(super) fn tag(self) -> u8 {
        match self {
            SignIn::Password => PASSWORD_TAG,
            SignIn::Certificate => CERTIFICATE_TAG,
            SignIn::PasswordOrCertificate => EITHER_TAG,
        }
    }

    /// The way `tag` keeps, read by `r`.
    pub(super) fn of_tag(r: &Reader<'_>, tag: u8) -> Result<SignIn> {
        match tag {
            PASSWORD_TAG => Ok(SignIn::Password),
            CERTIFICATE_TAG => Ok(SignIn::Certificate),
            EITHER_TAG => Ok(SignIn::PasswordOrCertificate),
            _ => Err(r.corrupt(&format!("no way of signing in has tag {tag}"))),
        }
    }
}

/// \[EXTENSION\] RULES.md D2734, D2735. The way of signing in a statement
/// writes, by whether it writes PASSWORD and CERTIFICATE.
pub(super) fn written((password, certificate): (bool, bool)) -> SignIn {
    match (password, certificate) {
        (true, true) => SignIn::PasswordOrCertificate,
        (true, false) => SignIn::Password,
        (false, _) => SignIn::Certificate,
    }
}

/// Writes the user `name` and how it signs in, as the log keeps them.
pub(crate) fn put_sign_in(out: &mut Vec<u8>, name: &str, sign_in: SignIn) {
    out.put_str(name);
    out.put_u8(sign_in.tag());
}

/// The record `put_sign_in` wrote.
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon or keep no way of signing in.
pub(crate) fn sign_in_change(r: &mut Reader<'_>) -> Result<Change> {
    let name = r.str()?;
    let tag = r.u8()?;
    Ok(Change::UserSignIn { name, sign_in: SignIn::of_tag(r, tag)? })
}

/// Writes how each user of `all` signs in, as an image keeps them at its
/// end.
pub(crate) fn put_sign_ins(out: &mut Vec<u8>, all: &[(String, SignIn)]) {
    out.put_u32(count_of(all.len()));
    for (name, sign_in) in all {
        put_sign_in(out, name, *sign_in);
    }
}

/// What `put_sign_ins` wrote, or none of an older image that ends before
/// them (RULES.md D2731).
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon or keep no way of signing in.
pub(crate) fn sign_ins(r: &mut Reader<'_>) -> Result<Vec<(String, SignIn)>> {
    if r.at_end() {
        return Ok(Vec::new());
    }
    (0..r.u32()?)
        .map(|_| {
            let name = r.str()?;
            let tag = r.u8()?;
            Ok((name, SignIn::of_tag(r, tag)?))
        })
        .collect()
}

impl Users {
    /// How the user `name` signs in, as kept, or as its verifier says if
    /// nothing is kept (RULES.md D2731); none if it is no user.
    pub(crate) fn sign_in_of(&self, name: &str) -> Option<SignIn> {
        let verifier = self.verifiers.get(name)?;
        Some(self.sign_ins.get(name).copied().unwrap_or_else(|| SignIn::of_verifier(verifier)))
    }

    /// The users whose way of signing in is kept, and their ways, in order
    /// of name.
    pub(crate) fn all_sign_ins(&self) -> impl Iterator<Item = (&String, &SignIn)> {
        self.sign_ins.iter()
    }

    /// Keeps how `name` signs in, or with none forgets it, as a log record
    /// or an image says. The record was checked when it was made.
    pub(crate) fn replay_sign_in(&mut self, name: &str, sign_in: Option<SignIn>) {
        let all = Arc::make_mut(&mut self.sign_ins);
        match sign_in {
            Some(way) => all.insert(name.to_owned(), way),
            None => all.remove(name),
        };
    }

    /// The verifier a mechanism of passwords checks a password of `name`
    /// against, none if it is no user, signs in by certificate alone, or
    /// has none (RULES.md D2733).
    fn password_verifier(&self, name: &str) -> Option<&Vec<u8>> {
        let by_password = self.sign_in_of(name).is_some_and(SignIn::by_password);
        self.verifiers.get(name).filter(|v| by_password && !v.is_empty())
    }
}

impl State {
    /// Keeps how the user `name` signs in, and logs it.
    pub(super) fn define_sign_in(&mut self, name: &str, sign_in: SignIn) -> Result<()> {
        self.users.replay_sign_in(name, Some(sign_in));
        self.log_definition(None, Change::UserSignIn { name: name.to_owned(), sign_in })
    }

    /// \[EXTENSION\] RULES.md D2736. Refuses a new verifier for `name` if it
    /// signs in by certificate alone, so no password is given it but by
    /// SIGN IN BY PASSWORD.
    pub(super) fn takes_password(&self, name: &str) -> Result<()> {
        if self.users.sign_in_of(name) == Some(SignIn::Certificate) {
            let why = format!("RULES.md D2736: {name} signs in by certificate alone, so it takes a password only by SIGN IN BY PASSWORD");
            return Err(refused(&why));
        }
        Ok(())
    }

    /// \[EXTENSION\] RULES.md D2735. Makes the user `name` sign in by
    /// `sign_in`, with `verifier` if one is given, and logs it. A user
    /// that signs in by certificate alone drops its verifier. One that
    /// signs in by password takes the verifier given, or keeps its own if
    /// it signed in by password already, and is refused if it did not and
    /// none is given.
    fn sign_in_by(&mut self, name: &str, sign_in: SignIn, verifier: Option<&[u8]>) -> Result<()> {
        let Some(was) = self.users.sign_in_of(name) else {
            return Err(refused(&format!("there is no user {name}")));
        };
        let kept = match (sign_in.by_password(), verifier) {
            (false, _) => Some(&[][..]),
            (true, Some(given)) => Some(given),
            (true, None) => None,
        };
        let has = self.users.password_verifier(name).is_some();
        if kept.is_none() && !(was.by_password() && has) {
            let why = format!("RULES.md D2735: {name} has no password, so SIGN IN BY {} gives it one", sign_in.words());
            return Err(refused(&why));
        }
        // The new verifier and the way it signs in are one record, so a log
        // cut after it never holds one without the other (RULES.md D2794).
        match kept {
            Some(new) => self.define_user(name, Some(new), (Act::Change, UserMade { sign_in: Some(sign_in), ..UserMade::default() })),
            None => self.define_sign_in(name, sign_in),
        }
    }
}

impl Database {
    /// \[EXTENSION\] Creates the user `name`, signing in by `sign_in`, with
    /// `verifier` and `limits`, as CREATE USER does (RULES.md D2734). A
    /// user that signs in by certificate alone keeps no verifier, whatever
    /// is given.
    ///
    /// # Errors
    ///
    /// As `create_user`'s, and SQLCODE -103 if it signs in by password and
    /// `verifier` is empty.
    pub fn create_user_signing_in(&self, name: &str, (verifier, sign_in): (&[u8], SignIn), limits: UserLimits) -> Result<()> {
        self.create_signing_in(Asker::Api, name, (verifier, sign_in), (limits, None))
    }

    /// Creates the user `name` as `create_user_signing_in` does, with the
    /// default role `role` too, as CREATE USER does (RULES.md D2601,
    /// D2734), asked by `asker` (RULES.md D2743).
    pub(super) fn create_signing_in(
        &self,
        asker: Asker<'_>,
        name: &str,
        (verifier, sign_in): (&[u8], SignIn),
        (limits, role): (UserLimits, Option<&str>),
    ) -> Result<()> {
        if sign_in.by_password() && verifier.is_empty() {
            return Err(refused(&format!("RULES.md D2734: {name} signs in by password, so it is given one")));
        }
        let kept = if sign_in.by_password() { verifier } else { &[] };
        self.user((name, Some(kept)), (Act::Create, asker), (limits, Some(sign_in), role))
    }

    /// \[EXTENSION\] How the user `name` signs in, none if it is no user
    /// (RULES.md D2730, D2731).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn sign_in(&self, name: &str) -> Result<Option<SignIn>> {
        Ok(self.snapshot()?.users.sign_in_of(name))
    }

    /// \[EXTENSION\] Makes the user `name` sign in by `sign_in`, as ALTER
    /// USER ... SIGN IN BY does (RULES.md D2735). By certificate alone its
    /// verifier is dropped. By password it takes `verifier`, or keeps its
    /// own if it signed in by password already.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user, or it signs in by password
    /// with no verifier given and none of its own; any error of the log.
    pub fn set_sign_in(&self, name: &str, sign_in: SignIn, verifier: Option<&[u8]>) -> Result<()> {
        self.sign_in_as(Asker::Api, name, sign_in, verifier)
    }

    /// `set_sign_in`, asked by `asker`, checked to manage the user in the
    /// same change (RULES.md D2743).
    pub(super) fn sign_in_as(&self, asker: Asker<'_>, name: &str, sign_in: SignIn, verifier: Option<&[u8]>) -> Result<()> {
        self.change(|st| {
            st.may_manage(asker, name, Act::Change)?;
            st.sign_in_by(name, sign_in, verifier)
        })?;
        self.emit(&crate::diagnostics::Event::UserChanged { name: name.to_owned(), dropped: false });
        Ok(())
    }

    /// \[EXTENSION\] The verifier a mechanism of passwords checks a password
    /// of the user `name` against. It is none if there is no such user, if
    /// the user signs in by certificate alone, or if it has no verifier, so
    /// each such user is refused as a user not there is (RULES.md D2733).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn password_verifier(&self, name: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.snapshot()?.users.password_verifier(name).cloned())
    }

    /// \[EXTENSION\] Whether a certificate naming `name` may sign it in: it
    /// is a user, and signs in by certificate (RULES.md D2732).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn signs_in_by_certificate(&self, name: &str) -> Result<bool> {
        Ok(self.snapshot()?.users.sign_in_of(name).is_some_and(SignIn::by_certificate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D2730, D2731. Each way of signing in
    /// is written and read back, in a record and in an image's list, and
    /// an image that ends before the list reads as none kept. A byte that
    /// keeps no way is refused (SQLCODE -916). A user with a verifier
    /// signs in by password where nothing says, and one without by
    /// certificate. Each way takes the mechanisms its words name.
    #[test]
    fn ways_of_signing_in_are_kept_and_defaulted() {
        let all = [SignIn::Password, SignIn::Certificate, SignIn::PasswordOrCertificate];
        for way in all {
            let mut out = Vec::new();
            put_sign_in(&mut out, "ANN", way);
            let read = sign_in_change(&mut Reader::new(&out, "sign-in")).unwrap();
            assert!(matches!(read, Change::UserSignIn { ref name, sign_in } if name == "ANN" && sign_in == way), "{way:?}");
        }
        let listed: Vec<(String, SignIn)> = all.iter().map(|w| (w.words().to_owned(), *w)).collect();
        let mut out = Vec::new();
        put_sign_ins(&mut out, &listed);
        assert_eq!(sign_ins(&mut Reader::new(&out, "image")).unwrap(), listed);
        assert!(sign_ins(&mut Reader::new(&[], "image")).unwrap().is_empty(), "an older image");
        let bad = [0, 0, 0, 0, 9];
        assert_eq!(sign_in_change(&mut Reader::new(&bad, "sign-in")).unwrap_err().code, crate::error::Code::Corrupt);
        assert_eq!((SignIn::of_verifier(b"v"), SignIn::of_verifier(b"")), (SignIn::Password, SignIn::Certificate));
        let takes: Vec<(bool, bool)> = all.iter().map(|w| (w.by_password(), w.by_certificate())).collect();
        assert_eq!(takes, [(true, false), (false, true), (true, true)]);
        let longest = all.iter().map(|w| w.words().len()).max();
        assert_eq!(longest, usize::try_from(SignIn::LONGEST).ok(), "SIGN_IN holds each");
    }

    /// Verifies: [EXTENSION] RULES.md D2731, D2733. A mechanism of
    /// passwords is given the verifier of a user that signs in by password
    /// or by either, or that nothing says of and has one, and none of a
    /// user that signs in by certificate alone, even one that keeps a
    /// verifier, of one whose verifier is empty, or of no user.
    #[test]
    fn only_users_of_passwords_have_a_verifier_to_check() {
        let mut users = Users::default();
        let ways =
            [("P", Some(SignIn::Password)), ("C", Some(SignIn::Certificate)), ("E", Some(SignIn::PasswordOrCertificate)), ("D", None)];
        for (name, way) in ways {
            users.replay_user(name, Some(b"v".to_vec()));
            users.replay_sign_in(name, way);
        }
        users.replay_user("Z", Some(Vec::new()));
        users.replay_sign_in("Z", Some(SignIn::Password));
        let found: Vec<bool> = ["P", "C", "E", "D", "Z", "NOBODY"].iter().map(|n| users.password_verifier(n).is_some()).collect();
        assert_eq!(found, [true, false, true, true, false, false]);
    }
}
