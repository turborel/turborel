//! The first user and its ownership of the database are one log record
//! (RULES.md D2791), and a user created and its limits, way of signing in
//! and default role are one too (RULES.md D2793), as are the limits and
//! the default role ALTER USER changes (RULES.md D2796), and a user
//! dropped and its leave to create roles (RULES.md D2798). So no log a
//! crash or a view change cuts holds users and no owner, or a user
//! without what its statement gave it.

use std::sync::Arc;

use turborel::db::{Credentials, CutoffChange, Database, SignIn, Standby, UserMade};
use turborel::error::Result;
use turborel::log::record::{Change, Record};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::txn::NO_TRANSACTION;
use turborel::value::types::TypeRegistry;

use crate::common::exec;

/// The records of `log` from `from` on, decoded.
fn records(log: &dyn Log, from: Lsn) -> Vec<(Lsn, Record)> {
    let types = TypeRegistry::default();
    log.read_from(from).map(|read| read.map(|(at, bytes)| (at, Record::decode(&bytes, &types).unwrap())).unwrap()).collect()
}

/// A database to follow another's log, given `records`.
fn following(records: &[(Lsn, Record)]) -> Database {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    let mut given = records.iter().map(|(at, record)| Ok((*at, record.encode())));
    Standby::replay(&db, &mut given).unwrap();
    db
}

/// A user's record, as a log holds it.
fn user(at: u64, name: &str, owns: bool) -> (Lsn, Record) {
    let made = UserMade { owns, ..UserMade::default() };
    (Lsn(at), Record { tx: NO_TRANSACTION, change: Change::User { name: name.into(), verifier: Some(b"v".to_vec()), made } })
}

/// Verifies: [DESIGN] RULES.md D43, D2791. The first user created logs
/// one record, which makes it the owner, and a later user one record that
/// does not. A log cut right after the first user's record, as a crash or
/// a view change cuts one, holds the user and the owner. Regression test
/// (R-TEST-7). The owner was a record of its own after the user's, each
/// committed alone, so a view change between the two left the next
/// primary a user and no owner.
#[test]
fn the_first_user_owns_the_database_in_its_own_record() {
    let log = Arc::new(MemoryLog::new());
    let db = Database::new();
    db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    let mark = log.end();
    db.create_user("ANN", b"a").unwrap();
    let first = records(&*log, mark);
    assert!(
        matches!(&first[..], [(_, Record { change: Change::User { name, made: UserMade { owns: true, .. }, .. }, .. })] if name == "ANN"),
        "one record, of the user and its ownership: {first:?}"
    );
    let mark = log.end();
    db.create_user("BOB", b"b").unwrap();
    let second = records(&*log, mark);
    assert!(
        matches!(&second[..], [(_, Record { change: Change::User { made: UserMade { owns: false, .. }, .. }, .. })]),
        "one record, owning nothing: {second:?}"
    );
    let cut = following(&first);
    assert_eq!((cut.users().unwrap(), cut.owner().unwrap().as_deref()), (vec!["ANN".to_owned()], Some("ANN")));
}

/// Verifies: [DESIGN] RULES.md D2791. A log written before the first
/// user's record named its ownership, and cut before the owner's record
/// that followed it, replays that user as the owner, as the first user
/// created owns the database. A later user replayed so owns nothing.
#[test]
fn a_first_user_logged_apart_from_its_ownership_replays_as_the_owner() {
    let db = following(&[user(1, "ANN", false)]);
    assert_eq!(db.owner().unwrap().as_deref(), Some("ANN"));
    let db = following(&[user(1, "ANN", false), user(2, "BOB", false)]);
    assert_eq!(db.owner().unwrap().as_deref(), Some("ANN"));
}

/// A credentials plug-in whose verifier is the password as given. A
/// test-local plug-in (RULES.md D6).
struct Plain;

impl Credentials for Plain {
    fn name(&self) -> &'static str {
        "plain"
    }
    fn verifier(&self, _user: &str, password: &str) -> Result<Vec<u8>> {
        Ok(password.as_bytes().to_vec())
    }
}

/// Verifies: [DESIGN] RULES.md D2793, D2794. A user CREATE USER makes with
/// a password or a certificate, a limit and a default role is one log
/// record, and a log cut right after it, as a crash or a view change cuts
/// one, holds the user signing in either way, with its limit and its
/// role. A user that SIGN IN BY PASSWORD gives a new verifier is one
/// record too, and a log cut after it holds the verifier and the way.
/// Regression test (R-TEST-7). The user's limits, its way and its role
/// were each a record of their own after the user's, each committed
/// alone, so a log cut after the first held a user signing in by password
/// alone, with no limit and no default role.
#[test]
fn a_user_and_what_its_statement_gave_it_are_one_record() {
    let log = Arc::new(MemoryLog::new());
    let db = Database::new();
    db.set_credentials(Box::new(Plain)).unwrap();
    db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    db.create_user("OWNER", b"o").unwrap();
    let s = db.session("OWNER");
    exec(&s, "CREATE ROLE R").unwrap();
    s.commit().unwrap();
    let mark = log.end();
    exec(&s, "CREATE USER DAN WITH PASSWORD 'd' OR CERTIFICATE CONNECTION LIMIT 2 DEFAULT ROLE R").unwrap();
    s.commit().unwrap();
    let all = records(&*log, Lsn(0));
    let made = all.iter().position(|(at, _)| *at >= mark).unwrap();
    let cut = following(&all[..=made]);
    let held = (cut.sign_in("DAN").unwrap(), cut.user_limits("DAN").unwrap().connections, cut.default_role("DAN").unwrap());
    assert_eq!(held, (Some(SignIn::PasswordOrCertificate), Some(2), Some("R".to_owned())));
    exec(&s, "CREATE USER EVE CERTIFICATE").unwrap();
    s.commit().unwrap();
    let mark = log.end();
    db.set_sign_in("EVE", SignIn::Password, Some(b"e")).unwrap();
    let all = records(&*log, Lsn(0));
    let changed = all.iter().position(|(at, _)| *at >= mark).unwrap();
    let cut = following(&all[..=changed]);
    assert_eq!((cut.sign_in("EVE").unwrap(), cut.password_verifier("EVE").unwrap()), (Some(SignIn::Password), Some(b"e".to_vec())));
}

/// The records of `log`, and where the first record at or after `mark`
/// is among them.
fn after(log: &MemoryLog, mark: Lsn) -> (Vec<(Lsn, Record)>, usize) {
    let all = records(log, Lsn(0));
    let first = all.iter().position(|(at, _)| *at >= mark).unwrap();
    (all, first)
}

/// Verifies: [DESIGN] RULES.md D2796, D2797, D2798. ALTER USER that
/// changes a user's limits and its default role is one log record, and a
/// log cut right after it, as a crash or a view change cuts one, holds
/// both, a limit and the role taken away as given and a limit and a role
/// set the same. DROP USER of a user that may create roles is one record
/// too, and a user of its name created later may create none. Regression
/// test (R-TEST-7). The limits and the role were each a record of their
/// own, each committed alone, so a log cut after the first held the
/// limits changed and the old role. DROP USER of such a user was refused,
/// as the leave it took away was of a user dropped already.
#[test]
fn an_alter_user_and_a_drop_are_one_record_each() {
    let log = Arc::new(MemoryLog::new());
    let db = Database::new();
    db.set_credentials(Box::new(Plain)).unwrap();
    db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    db.create_user("OWNER", b"o").unwrap();
    let s = db.session("OWNER");
    for sql in ["CREATE ROLE R", "CREATE ROLE Q", "CREATE USER BOB WITH PASSWORD 'b' CONNECTION LIMIT 3 DEFAULT ROLE R"] {
        exec(&s, sql).unwrap();
        s.commit().unwrap();
    }
    let held = |cut: &Database| (cut.user_limits("BOB").unwrap().connections, cut.default_role("BOB").unwrap());
    let alters = [
        ("ALTER USER BOB NO CONNECTION LIMIT NO DEFAULT ROLE", (None, None)),
        ("ALTER USER BOB CONNECTION LIMIT 5 DEFAULT ROLE Q", (Some(5), Some("Q".to_owned()))),
    ];
    for (sql, then) in alters {
        let mark = log.end();
        exec(&s, sql).unwrap();
        s.commit().unwrap();
        let (all, first) = after(&log, mark);
        let cut = following(&all[..=first]);
        assert_eq!((held(&cut), cut.password_verifier("BOB").unwrap()), (then, Some(b"b".to_vec())), "{sql}");
    }
    exec(&s, "ALTER USER BOB CREATE ROLE").unwrap();
    s.commit().unwrap();
    let mark = log.end();
    exec(&s, "DROP USER BOB").unwrap();
    s.commit().unwrap();
    let (all, first) = after(&log, mark);
    let apart = all[first..].iter().filter(|(_, record)| matches!(record.change, Change::RoleCreator { .. })).count();
    assert_eq!(apart, 0, "one record: {:?}", &all[first..]);
    exec(&s, "CREATE USER BOB WITH PASSWORD 'b'").unwrap();
    s.commit().unwrap();
    assert!(exec(&db.session("BOB"), "CREATE ROLE X").is_err());
}

/// Verifies: [EXTENSION] RULES.md D2791, D3022. The owner's record and the
/// record of its certificate cutoff each read back from the log as they
/// were written, the first owning the database and the second setting the
/// cutoff, and a replica that follows the log restores both. One record
/// that both owns the database and sets a cutoff replays both too.
#[test]
fn an_owner_with_a_cutoff_round_trips_through_the_log() {
    let log = Arc::new(MemoryLog::new());
    let db = Database::new();
    db.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    let mark = log.end();
    db.create_user("ANN", b"a").unwrap();
    db.refuse_certificates_before("ANN", Some(7)).unwrap();
    let logged = records(&*log, mark);
    let types = TypeRegistry::default();
    for (_, record) in &logged {
        assert_eq!(Record::decode(&record.encode(), &types).unwrap().encode(), record.encode(), "{record:?}");
    }
    assert!(
        matches!(
            &logged[..],
            [
                (_, Record { change: Change::User { made: UserMade { owns: true, cutoff: CutoffChange::Kept, .. }, .. }, .. }),
                (_, Record { change: Change::User { made: UserMade { owns: false, cutoff: CutoffChange::Set(7), .. }, .. }, .. }),
            ]
        ),
        "{logged:?}"
    );
    let replica = following(&logged);
    assert_eq!((replica.owner().unwrap().as_deref(), replica.certificate_cutoff("ANN").unwrap()), (Some("ANN"), Some(7)));
    let made = UserMade { owns: true, cutoff: CutoffChange::Set(9), ..UserMade::default() };
    let both = Change::User { name: "ANN".into(), verifier: Some(b"v".to_vec()), made };
    let replica = following(&[(Lsn(1), Record { tx: NO_TRANSACTION, change: both })]);
    assert_eq!((replica.owner().unwrap().as_deref(), replica.certificate_cutoff("ANN").unwrap()), (Some("ANN"), Some(9)));
}
