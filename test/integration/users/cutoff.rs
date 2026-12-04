//! A user's certificate cutoff (RULES.md D3020 to D3024). ALTER USER ...
//! REFUSE CERTIFICATES ISSUED BEFORE sets it, of a timestamp string or the
//! clock's CURRENT_TIMESTAMP, and REFUSE NO CERTIFICATES takes it away.
//! INFORMATION_SCHEMA.USERS shows it, the owner and a holder of USER_ADMIN
//! set it, and it is kept across a crash and a checkpoint.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::{Database, OpenOptions, SignIn, UserLimits};
use turborel::error::Code;

use super::Reversed;
use crate::common::{Scratch, after_crash, exec, failure, rows};
use crate::roles::committed;

/// 2025-01-01 00:00:00 UTC, in seconds from the Unix epoch.
const NEW_YEAR: i64 = 1_735_689_600;
/// `NEW_YEAR`, in microseconds.
const NEW_YEAR_MICROS: i64 = 1_735_689_600_000_000;
/// A second before `NEW_YEAR`.
const BEFORE: i64 = 1_735_689_599;
/// A second after `NEW_YEAR`.
const AFTER: i64 = 1_735_689_601;

/// What USERS shows of each user's cutoff, in order of name.
const SHOWN: &str = "SELECT USER_NAME, CERTIFICATE_CUTOFF FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME";

/// A database owned by OWNER, its clock fixed at `NEW_YEAR`, which makes
/// verifiers by `Reversed`. ANN signs in by certificate, ADM holds
/// USER_ADMIN, and CAROL signs in by password.
fn owned() -> (Database, Arc<FixedClock>) {
    let db = Database::new();
    let clock = Arc::new(FixedClock::at(NEW_YEAR_MICROS));
    db.set_clock(Arc::clone(&clock) as Arc<dyn turborel::clock::Clock>).unwrap();
    db.set_credentials(Box::new(Reversed)).unwrap();
    for user in ["OWNER", "ADM", "CAROL"] {
        db.create_user(user, format!("{user}:x").as_bytes()).unwrap();
    }
    db.create_user_signing_in("ANN", (b"", SignIn::Certificate), UserLimits::default()).unwrap();
    committed(&db, "OWNER", &["GRANT USER_ADMIN TO ADM"]);
    (db, clock)
}

/// Whether a certificate of `user` issued at each of `issued`, seconds
/// from the Unix epoch, signs it in.
fn in_time(db: &Database, user: &str, issued: &[i64]) -> Vec<bool> {
    issued.iter().map(|i| db.certificate_issued_in_time(user, Some(*i)).unwrap()).collect()
}

/// Verifies: [EXTENSION] RULES.md D3020, D3021, D3024. REFUSE
/// CERTIFICATES ISSUED BEFORE a TIMESTAMP string sets ANN's cutoff, in UTC
/// unless it writes its zone, and USERS shows it, null for the users
/// without one. A certificate issued at the cutoff or after signs her in,
/// one issued before does not, and one whose time is unknown does not
/// while she keeps one. CURRENT_TIMESTAMP is the database clock's instant.
/// REFUSE NO CERTIFICATES takes the cutoff away, so every certificate
/// signs her in again. A user that signs in by password may keep one.
#[test]
fn a_cutoff_refuses_the_certificates_issued_before_it() {
    let (db, clock) = owned();
    let s = db.session("OWNER");
    assert_eq!(in_time(&db, "ANN", &[0, NEW_YEAR]), [true, true], "no cutoff");
    exec(&s, "ALTER USER ann REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '2025-01-01 00:00:00'").unwrap();
    assert_eq!(db.certificate_cutoff("ANN").unwrap(), Some(NEW_YEAR_MICROS));
    assert_eq!(in_time(&db, "ANN", &[BEFORE, NEW_YEAR, AFTER]), [false, true, true]);
    assert!(!db.certificate_issued_in_time("ANN", None).unwrap(), "a time unknown");
    exec(&s, "ALTER USER carol REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '2025-01-01 02:00:00+02:00'").unwrap();
    assert_eq!(db.certificate_cutoff("CAROL").unwrap(), Some(NEW_YEAR_MICROS), "its zone written");
    let shown = rows(&s, SHOWN).unwrap();
    s.commit().unwrap();
    let new_year = "2025-01-01 00:00:00.000000+00:00";
    assert_eq!(shown, ["ADM,NULL".to_owned(), format!("ANN,{new_year}"), format!("CAROL,{new_year}"), "OWNER,NULL".to_owned()]);
    clock.set(1_735_689_601_500_000);
    exec(&s, "ALTER USER ann REFUSE CERTIFICATES ISSUED BEFORE CURRENT_TIMESTAMP").unwrap();
    assert_eq!(db.certificate_cutoff("ANN").unwrap(), Some(1_735_689_601_500_000), "the clock's");
    assert_eq!(in_time(&db, "ANN", &[AFTER, 1_735_689_602]), [false, true], "within its second, and the next");
    exec(&s, "ALTER USER ann REFUSE NO CERTIFICATES").unwrap();
    assert_eq!(db.certificate_cutoff("ANN").unwrap(), None);
    assert_eq!(in_time(&db, "ANN", &[0]), [true], "taken away");
    assert!(db.certificate_issued_in_time("ANN", None).unwrap());
}

/// Verifies: [EXTENSION] RULES.md D3020, D3024, D2743, D2748. A holder of
/// USER_ADMIN sets the cutoff of a user it manages, and is refused the
/// owner's (SQLSTATE 42T01). Any other user is refused (SQLCODE -104). A
/// user not there is refused (SQLCODE -103), a timestamp string that is
/// no timestamp too (SQLCODE -301, SQLSTATE 22007), and so is the
/// statement in a transaction (SQLCODE -917), nothing changed. The API
/// sets and takes away a cutoff unchecked.
#[test]
fn the_owner_and_a_holder_set_a_cutoff() {
    let (db, _) = owned();
    let a = db.session("ADM");
    a.run("ALTER USER ann REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '2025-01-01 00:00:00'").unwrap();
    assert_eq!(db.certificate_cutoff("ANN").unwrap(), Some(NEW_YEAR_MICROS), "a holder");
    let refused = failure(a.run("ALTER USER owner REFUSE CERTIFICATES ISSUED BEFORE CURRENT_TIMESTAMP"));
    assert_eq!(refused, (Code::Privilege, "42T01".to_owned()), "the owner, by a holder");
    let c = db.session("CAROL");
    assert_eq!(failure(c.run("ALTER USER ann REFUSE NO CERTIFICATES")).0, Code::Privilege, "neither owner nor holder");
    let s = db.session("OWNER");
    assert_eq!(exec(&s, "ALTER USER nope REFUSE NO CERTIFICATES"), Err(Code::SyntaxRule), "no such user");
    let wrong = failure(s.run("ALTER USER ann REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP 'soon'"));
    assert_eq!(wrong, (Code::Data, "22007".to_owned()));
    rows(&s, SHOWN).unwrap();
    assert_eq!(exec(&s, "ALTER USER ann REFUSE NO CERTIFICATES"), Err(Code::TransactionState), "in a transaction");
    s.rollback().unwrap();
    assert_eq!(db.certificate_cutoff("ANN").unwrap(), Some(NEW_YEAR_MICROS), "nothing changed");
    assert_eq!(db.certificate_cutoff("OWNER").unwrap(), None);
    db.refuse_certificates_before("OWNER", Some(7)).unwrap();
    assert_eq!(db.certificate_cutoff("OWNER").unwrap(), Some(7));
    db.refuse_certificates_before("OWNER", None).unwrap();
    assert_eq!(db.certificate_cutoff("OWNER").unwrap(), None);
    assert_eq!(db.refuse_certificates_before("NOPE", Some(7)).err().map(|e| e.code), Some(Code::SyntaxRule));
}

/// Verifies: [EXTENSION] RULES.md D3022; [DESIGN] RULES.md D25. Each
/// user's cutoff is kept with it. After a crash, a cutoff set before a
/// checkpoint comes back from its image, and one set or taken away after
/// from the log, and all of them from a checkpoint taken once recovered.
/// A new password, or a new way of signing in, keeps the user's cutoff,
/// and the verifier its cutoff was logged with stays the user's. A user
/// dropped loses its cutoff, and made again has none.
#[test]
fn a_cutoff_survives_a_crash_and_a_checkpoint() {
    let scratch = Scratch::new("users-cutoff");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let db = open();
    for user in ["OWNER", "ANN", "BOB", "DAN", "EVE"] {
        db.create_user(user, user.as_bytes()).unwrap();
    }
    db.refuse_certificates_before("ANN", Some(1)).unwrap();
    db.refuse_certificates_before("DAN", Some(2)).unwrap();
    db.checkpoint().unwrap();
    db.refuse_certificates_before("BOB", Some(3)).unwrap();
    db.refuse_certificates_before("DAN", None).unwrap();
    db.set_verifier("BOB", b"new").unwrap();
    db.set_sign_in("ANN", SignIn::PasswordOrCertificate, None).unwrap();
    db.refuse_certificates_before("EVE", Some(4)).unwrap();
    db.drop_user("EVE").unwrap();
    db.create_user("EVE", b"EVE").unwrap();
    drop(db);
    let expected = |db: &Database| {
        let all: Vec<_> = ["ANN", "BOB", "DAN", "EVE", "OWNER"].iter().map(|u| db.certificate_cutoff(u).unwrap()).collect();
        assert_eq!(all, [Some(1), Some(3), None, None, None]);
        assert_eq!((db.verifier("ANN").unwrap(), db.verifier("BOB").unwrap()), (Some(b"ANN".to_vec()), Some(b"new".to_vec())));
        assert_eq!(db.sign_in("ANN").unwrap(), Some(SignIn::PasswordOrCertificate));
    };
    let db = open();
    expected(&db);
    db.checkpoint().unwrap();
    drop(db);
    expected(&open());
}

/// Verifies: [EXTENSION] RULES.md D2791, D3022. The owner, the first user
/// created, keeps both its ownership and its cutoff through a crash, its
/// cutoff set before a checkpoint and changed after it, and through a
/// checkpoint taken once recovered.
#[test]
fn an_owner_keeps_its_cutoff_through_recovery() {
    let scratch = Scratch::new("users-owner-cutoff");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let db = open();
    db.create_user("OWNER", b"OWNER").unwrap();
    db.refuse_certificates_before("OWNER", Some(1)).unwrap();
    db.checkpoint().unwrap();
    db.refuse_certificates_before("OWNER", Some(5)).unwrap();
    drop(db);
    let expected = |db: &Database| {
        assert_eq!((db.owner().unwrap().as_deref(), db.certificate_cutoff("OWNER").unwrap()), (Some("OWNER"), Some(5)));
    };
    let db = open();
    expected(&db);
    db.checkpoint().unwrap();
    drop(db);
    expected(&open());
}

/// Verifies: [EXTENSION] RULES.md D3022, D2797. A user whose default role
/// is taken away by ALTER USER and that keeps a certificate cutoff keeps
/// both, no default role and its cutoff, through a crash, whose recovery
/// replays the log, and a checkpoint taken after, whatever order the two
/// statements came in.
#[test]
fn a_cutoff_and_no_default_role_survive_a_crash_and_a_replay() {
    let scratch = Scratch::new("users-cutoff-no-role");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db.set_credentials(Box::new(Reversed)).unwrap();
        db
    };
    let db = open();
    db.create_user("OWNER", b"OWNER").unwrap();
    let s = db.session("OWNER");
    for sql in [
        "CREATE ROLE R",
        "CREATE USER ANN WITH PASSWORD 'a' DEFAULT ROLE R",
        "CREATE USER BOB WITH PASSWORD 'b' DEFAULT ROLE R",
        "ALTER USER ANN NO DEFAULT ROLE",
        "ALTER USER ANN REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '1970-01-01 00:00:01'",
        "ALTER USER BOB REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '1970-01-01 00:00:02'",
        "ALTER USER BOB NO DEFAULT ROLE",
    ] {
        exec(&s, sql).unwrap();
        s.commit().unwrap();
    }
    drop(s);
    drop(db);
    let held = |db: &Database| {
        let of = |u: &str| (db.default_role(u).unwrap(), db.certificate_cutoff(u).unwrap());
        assert_eq!((of("ANN"), of("BOB")), ((None, Some(1_000_000)), (None, Some(2_000_000))));
    };
    let db = open();
    held(&db);
    db.checkpoint().unwrap();
    drop(db);
    held(&open());
}
