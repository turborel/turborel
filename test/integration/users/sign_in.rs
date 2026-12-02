//! How a user signs in (RULES.md D2730 to D2736). CREATE USER names it,
//! ALTER USER ... SIGN IN BY changes it by its rules, INFORMATION_SCHEMA.USERS
//! shows it, and it is kept across a crash and a checkpoint.

use turborel::db::{Database, OpenOptions, SignIn, UserLimits};
use turborel::error::Code;

use super::Reversed;
use crate::common::{Scratch, after_crash, exec, rows};

/// What USERS shows of how each user signs in, in order of name.
const SHOWN: &str = "SELECT USER_NAME, SIGN_IN FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME";

/// A database owned by OWNER, which makes users of passwords by `Reversed`.
fn owned() -> Database {
    let db = Database::new();
    db.set_credentials(Box::new(Reversed)).unwrap();
    db.create_user("OWNER", b"OWNER:x").unwrap();
    db
}

/// How `name` signs in, what a mechanism of passwords checks against, and
/// whether a certificate signs it in.
fn ways(db: &Database, name: &str) -> (Option<SignIn>, Option<Vec<u8>>, bool) {
    (db.sign_in(name).unwrap(), db.password_verifier(name).unwrap(), db.signs_in_by_certificate(name).unwrap())
}

/// Verifies: [EXTENSION] RULES.md D2730, D2734. CREATE USER names how a
/// user signs in, by PASSWORD with its literal, by CERTIFICATE, or by
/// PASSWORD with its literal OR CERTIFICATE, WITH optional and limits after.
/// A user of CERTIFICATE keeps no verifier, so no mechanism of passwords
/// has one to check, and a user of PASSWORD is signed into by no
/// certificate. USERS shows each. A statement naming neither, OR without
/// CERTIFICATE, or a literal after CERTIFICATE, is refused (SQLCODE -102),
/// nothing made. The API creates a user of PASSWORD only with a verifier
/// (SQLCODE -103).
#[test]
fn create_user_names_how_its_user_signs_in() {
    let db = owned();
    let s = db.session("OWNER");
    exec(&s, "CREATE USER ann PASSWORD 'a'").unwrap();
    exec(&s, "CREATE USER bob CERTIFICATE").unwrap();
    exec(&s, "CREATE USER carol WITH PASSWORD 'c' OR CERTIFICATE").unwrap();
    exec(&s, "CREATE USER dan WITH CERTIFICATE CONNECTION LIMIT 2").unwrap();
    assert_eq!(ways(&db, "ANN"), (Some(SignIn::Password), Some(b"ANN:a".to_vec()), false));
    assert_eq!(ways(&db, "BOB"), (Some(SignIn::Certificate), None, true));
    assert_eq!(db.verifier("BOB").unwrap().as_deref(), Some(&b""[..]), "no verifier kept");
    assert_eq!(ways(&db, "CAROL"), (Some(SignIn::PasswordOrCertificate), Some(b"CAROL:c".to_vec()), true));
    assert_eq!(db.user_limits("DAN").unwrap().connections, Some(2));
    assert_eq!(ways(&db, "NOPE"), (None, None, false));
    let shown = rows(&s, SHOWN).unwrap();
    s.commit().unwrap();
    let expected = ["ANN,PASSWORD", "BOB,CERTIFICATE", "CAROL,PASSWORD OR CERTIFICATE", "DAN,CERTIFICATE", "OWNER,PASSWORD"];
    assert_eq!(shown, expected);
    for wrong in ["CREATE USER eve", "CREATE USER eve PASSWORD 'e' OR", "CREATE USER eve CERTIFICATE 'e'", "CREATE USER eve OR CERTIFICATE"]
    {
        assert_eq!(exec(&s, wrong), Err(Code::Syntax), "{wrong}");
    }
    assert!(!db.is_user("EVE").unwrap(), "nothing made");
    let refused = db.create_user_signing_in("EVE", (b"", SignIn::PasswordOrCertificate), UserLimits::default());
    assert_eq!(refused.err().map(|e| e.code), Some(Code::SyntaxRule), "a password user with no verifier");
    db.create_user_signing_in("EVE", (b"dropped", SignIn::Certificate), UserLimits::default()).unwrap();
    assert_eq!(ways(&db, "EVE"), (Some(SignIn::Certificate), None, true));
    assert_eq!(db.verifier("EVE").unwrap().as_deref(), Some(&b""[..]), "a certificate user keeps none given");
}

/// Verifies: [EXTENSION] RULES.md D2735, D2736. SIGN IN BY CERTIFICATE
/// drops a user's verifier. A user that signs in by certificate alone is
/// refused a password by ALTER USER ... PASSWORD and by `set_verifier`, and
/// by SIGN IN BY PASSWORD, or PASSWORD OR CERTIFICATE, without a literal
/// (SQLCODE -103), nothing changed. With a literal it takes that password.
/// A user that signs in by password keeps its verifier under SIGN IN BY
/// PASSWORD, or PASSWORD OR CERTIFICATE, written without one, and takes a
/// new one written. MC/DC pairs of the refusal without a literal: one
/// given against none (both of a certificate user); signing in by password
/// before against not (both without one); and a verifier of its own
/// against none (both of a password user). A user not there is refused
/// (-103), and so is SIGN IN without IN BY, or with CERTIFICATE before
/// PASSWORD (-102).
#[test]
fn sign_in_by_changes_how_a_user_signs_in_by_its_rules() {
    let db = owned();
    let s = db.session("OWNER");
    exec(&s, "CREATE USER ann PASSWORD 'a'").unwrap();
    exec(&s, "ALTER USER ann SIGN IN BY CERTIFICATE").unwrap();
    assert_eq!(ways(&db, "ANN"), (Some(SignIn::Certificate), None, true));
    assert_eq!(db.verifier("ANN").unwrap().as_deref(), Some(&b""[..]), "its verifier dropped");
    for refused in
        ["ALTER USER ann PASSWORD 'x'", "ALTER USER ann SIGN IN BY PASSWORD", "ALTER USER ann SIGN IN BY PASSWORD OR CERTIFICATE"]
    {
        assert_eq!(exec(&s, refused), Err(Code::SyntaxRule), "{refused}");
    }
    assert_eq!(db.set_verifier("ANN", b"x").err().map(|e| e.code), Some(Code::SyntaxRule), "by the API too");
    assert_eq!(ways(&db, "ANN"), (Some(SignIn::Certificate), None, true), "nothing changed");
    exec(&s, "ALTER USER ann SIGN IN BY PASSWORD 'n'").unwrap();
    assert_eq!(ways(&db, "ANN"), (Some(SignIn::Password), Some(b"ANN:n".to_vec()), false));
    exec(&s, "ALTER USER ann SIGN IN BY PASSWORD OR CERTIFICATE").unwrap();
    assert_eq!(ways(&db, "ANN"), (Some(SignIn::PasswordOrCertificate), Some(b"ANN:n".to_vec()), true), "kept");
    exec(&s, "ALTER USER ann SIGN IN BY PASSWORD").unwrap();
    assert_eq!(ways(&db, "ANN"), (Some(SignIn::Password), Some(b"ANN:n".to_vec()), false), "kept");
    exec(&s, "ALTER USER ann SIGN IN BY PASSWORD 'm' OR CERTIFICATE").unwrap();
    assert_eq!(ways(&db, "ANN"), (Some(SignIn::PasswordOrCertificate), Some(b"ANN:m".to_vec()), true), "a new one");
    exec(&s, "ALTER USER ann PASSWORD 'p'").unwrap();
    assert_eq!(ways(&db, "ANN").1, Some(b"ANN:p".to_vec()), "a user of either takes a new password");
    db.set_verifier("ANN", b"").unwrap();
    assert_eq!(exec(&s, "ALTER USER ann SIGN IN BY PASSWORD"), Err(Code::SyntaxRule), "a password user without a verifier");
    assert_eq!(exec(&s, "ALTER USER nope SIGN IN BY CERTIFICATE"), Err(Code::SyntaxRule), "no such user");
    for wrong in ["ALTER USER ann SIGN BY CERTIFICATE", "ALTER USER ann SIGN IN BY", "ALTER USER ann SIGN IN BY CERTIFICATE OR PASSWORD"] {
        assert_eq!(exec(&s, wrong), Err(Code::Syntax), "{wrong}");
    }
}

/// Verifies: [EXTENSION] RULES.md D2730, D2731; [DESIGN] RULES.md D25. How
/// each user signs in is kept with it. After a crash, a way set before a
/// checkpoint comes back from its image, and one set after from the log,
/// and all of them from a checkpoint taken once recovered. A user made by
/// the API with nothing said signs in by password if it has a verifier and
/// by certificate if it has none, as a user of a catalog older than the
/// ways does. A user dropped and made again takes its new way.
#[test]
fn how_users_sign_in_survives_a_crash_and_a_checkpoint() {
    let scratch = Scratch::new("users-sign-in");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let db = open();
    db.create_user("OWNER", b"v").unwrap();
    db.create_user("PLAIN", b"").unwrap();
    db.create_user_signing_in("ANN", (b"a", SignIn::PasswordOrCertificate), UserLimits::default()).unwrap();
    db.create_user_signing_in("DAN", (b"d", SignIn::PasswordOrCertificate), UserLimits::default()).unwrap();
    db.checkpoint().unwrap();
    db.set_sign_in("ANN", SignIn::Certificate, None).unwrap();
    db.create_user_signing_in("EVE", (b"e", SignIn::PasswordOrCertificate), UserLimits::default()).unwrap();
    db.create_user_signing_in("BOB", (b"b", SignIn::PasswordOrCertificate), UserLimits::default()).unwrap();
    db.drop_user("BOB").unwrap();
    db.create_user("BOB", b"b").unwrap();
    drop(db);
    let expected = |db: &Database| {
        let all: Vec<_> = ["ANN", "BOB", "DAN", "EVE", "OWNER", "PLAIN"].iter().map(|u| db.sign_in(u).unwrap()).collect();
        let either = Some(SignIn::PasswordOrCertificate);
        assert_eq!(
            all,
            [Some(SignIn::Certificate), Some(SignIn::Password), either, either, Some(SignIn::Password), Some(SignIn::Certificate)]
        );
        assert_eq!(db.password_verifier("ANN").unwrap(), None, "dropped with its way");
    };
    let db = open();
    expected(&db);
    db.checkpoint().unwrap();
    drop(db);
    expected(&open());
}
