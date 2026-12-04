//! \[EXTENSION\] The log of one user's statements (RULES.md D2980 to
//! D2989). The owner, or a holder of USER_ADMIN that manages the user,
//! turns it on by ALTER USER SET STATEMENT LOG. Each statement of the user
//! is kept with its text, its times, its SQLSTATE and its rows, refused
//! and failed ones too, and no other user's. INFORMATION_SCHEMA.STATEMENT_LOG
//! shows the entries to the owner and the holder. Retention bounds them by
//! days and by bytes, and they are kept through a crash and a checkpoint.

use std::path::Path;
use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::{Database, Session};
use turborel::error::Code;
use turborel::params::Params;

use crate::backups::open;
use crate::common::{Scratch, exec, failure, number, rows};
use crate::roles::committed;

/// Microseconds in a day.
const DAY: i64 = 86_400_000_000;

/// The columns of an entry a test compares, but its times and position.
const SHOWN: &str =
    "SELECT USER_NAME, PART, STATEMENT, RETURNED_SQLSTATE, ROW_COUNT FROM INFORMATION_SCHEMA.STATEMENT_LOG ORDER BY ENTRY, PART";

/// A database owned by OWNER, its clock standing at `clock`, with users
/// ANN and BOB, each owning a schema of its name with a table T, CAROL,
/// and ADM, who holds USER_ADMIN.
fn users(clock: &Arc<FixedClock>) -> Database {
    let db = Database::new();
    db.set_clock(Arc::clone(clock) as Arc<dyn turborel::clock::Clock>).unwrap();
    populated(&db);
    db
}

/// Makes `users`' users, schemas and grant in `db`.
fn populated(db: &Database) {
    for user in ["OWNER", "ANN", "BOB", "CAROL", "ADM"] {
        db.create_user(user, b"x").unwrap();
    }
    for auth in ["ANN", "BOB"] {
        db.schema(&format!("CREATE SCHEMA AUTHORIZATION {auth} CREATE TABLE T (K INTEGER)")).unwrap();
    }
    committed(db, "OWNER", &["GRANT USER_ADMIN TO ADM"]);
}

/// The entries `auth` sees, as `SHOWN` gives them.
fn seen(db: &Database, auth: &str) -> Vec<String> {
    let s = db.session(auth);
    let found = rows(&s, SHOWN).unwrap();
    s.commit().unwrap();
    found
}

/// Runs `sql` as a user statement of `s`, and commits.
fn altered(s: &Session, sql: &str) {
    exec(s, sql).unwrap();
    s.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D2980, D2982, D2987. The owner turns
/// ANN's log on in SQL. Each of ANN's statements is kept whole, its
/// SQLSTATE and rows with it: one that changes rows, a query with the
/// rows fetched from its cursor, one refused as it is prepared, one that
/// fails as it runs, and a statement prepared, kept as it runs. Its times
/// are the database's clock's. BOB's statements are not kept, and USERS
/// shows ANN's log on and BOB's off.
#[test]
fn a_users_statements_are_kept_and_no_others() {
    let clock = Arc::new(FixedClock::at(5 * DAY));
    let db = users(&clock);
    altered(&db.session("OWNER"), "ALTER USER ANN SET STATEMENT LOG ON");
    let (ann, bob) = (db.session("ANN"), db.session("BOB"));
    exec(&ann, "INSERT INTO T VALUES (1), (2)").unwrap();
    exec(&bob, "INSERT INTO T VALUES (3)").unwrap();
    assert_eq!(rows(&ann, "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);
    let refused = failure(ann.execute("INSERT INTO NOWHERE VALUES (1)", &mut Params::new()));
    let failed = failure(ann.execute("INSERT INTO T VALUES (1 / 0)", &mut Params::new()));
    assert_eq!(failed.1, "22012");
    let p = ann.prepare("DELETE FROM T WHERE K = 1").unwrap();
    ann.execute_prepared(&p, &[]).unwrap();
    let unprepared = ann.prepare("SELECT FROM").expect_err("refused as it is prepared").sqlstate();
    ann.commit().unwrap();
    bob.commit().unwrap();
    assert_eq!(
        seen(&db, "OWNER"),
        [
            "ANN,1,INSERT INTO T VALUES (1), (2),00000,2".to_owned(),
            "ANN,1,SELECT K FROM T ORDER BY K,00000,2".to_owned(),
            format!("ANN,1,INSERT INTO NOWHERE VALUES (1),{},0", refused.1),
            "ANN,1,INSERT INTO T VALUES (1 / 0),22012,0".to_owned(),
            "ANN,1,DELETE FROM T WHERE K = 1,00000,1".to_owned(),
            format!("ANN,1,SELECT FROM,{},0", unprepared.as_str()),
        ]
    );
    let kept = db.statement_log().unwrap();
    assert!(kept.iter().all(|(_, e)| e.began == 5 * DAY && e.ended == 5 * DAY), "by the database's clock");
    assert!(kept.windows(2).all(|w| w[0].0 < w[1].0), "in order of position");
    let shown = rows(&db.session("OWNER"), "SELECT USER_NAME, STATEMENT_LOG FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME");
    assert_eq!(shown.unwrap(), ["ADM,NO", "ANN,YES", "BOB,NO", "CAROL,NO", "OWNER,NO"]);
}

/// Verifies: [EXTENSION] RULES.md D2980, D2987. Turned off, ANN's log
/// takes no more entries and keeps those it has. Turned on again, it
/// takes them. A user that is no user is refused (-103), and so is a
/// switch that is neither ON nor OFF (-102).
#[test]
fn turned_off_a_log_keeps_its_entries() {
    let db = users(&Arc::new(FixedClock::at(DAY)));
    let owner = db.session("OWNER");
    altered(&owner, "ALTER USER ANN SET STATEMENT LOG ON");
    let ann = db.session("ANN");
    exec(&ann, "INSERT INTO T VALUES (1)").unwrap();
    altered(&owner, "ALTER USER ANN SET STATEMENT LOG OFF");
    exec(&ann, "INSERT INTO T VALUES (2)").unwrap();
    assert_eq!(seen(&db, "OWNER"), ["ANN,1,INSERT INTO T VALUES (1),00000,1"], "kept, and no more taken");
    assert!(!db.logs_statements("ANN").unwrap());
    altered(&owner, "ALTER USER ANN SET STATEMENT LOG ON");
    exec(&ann, "INSERT INTO T VALUES (3)").unwrap();
    assert_eq!(seen(&db, "OWNER").len(), 2);
    assert_eq!(exec(&owner, "ALTER USER NOBODY SET STATEMENT LOG ON"), Err(Code::SyntaxRule));
    owner.rollback().unwrap();
    assert_eq!(exec(&owner, "ALTER USER ANN SET STATEMENT LOG MAYBE"), Err(Code::Syntax));
}

/// Verifies: [EXTENSION] RULES.md D2980, D2987. A holder of USER_ADMIN
/// turns on the log of a user it manages and sees that user's entries,
/// but not the owner's, whose log it may not turn on (42T01), nor those of
/// ANN, a schema's owner and so out of its reach (D3060). A user that is
/// neither may turn no log on (-104), its refusal kept, and sees no entry,
/// its own neither.
#[test]
fn the_owner_and_a_holder_see_the_entries() {
    let db = users(&Arc::new(FixedClock::at(DAY)));
    let adm = db.session("ADM");
    altered(&adm, "ALTER USER CAROL SET STATEMENT LOG ON");
    db.set_statement_log("OWNER", true).unwrap();
    db.set_statement_log("ANN", true).unwrap();
    assert_eq!(failure(adm.run("ALTER USER OWNER SET STATEMENT LOG OFF")), (Code::Privilege, "42T01".to_owned()));
    adm.rollback().unwrap();
    assert!(db.logs_statements("OWNER").unwrap(), "still on");
    let ann = db.session("ANN");
    let refused = failure(ann.run("ALTER USER BOB SET STATEMENT LOG ON"));
    assert_eq!(refused.0, Code::Privilege);
    ann.rollback().unwrap();
    exec(&db.session("CAROL"), "COMMIT").unwrap();
    exec(&db.session("OWNER"), "COMMIT").unwrap();
    assert_eq!(seen(&db, "ADM"), ["CAROL,1,COMMIT,00000,0"], "the users it manages, not the owner nor ANN, a schema's owner");
    assert_eq!(seen(&db, "ANN"), Vec::<String>::new(), "none, its own neither");
    let all = seen(&db, "OWNER");
    let ann = format!("ANN,1,ALTER USER BOB SET STATEMENT LOG ON,{},0", refused.1);
    let before = [ann, "CAROL,1,COMMIT,00000,0".to_owned(), "OWNER,1,COMMIT,00000,0".to_owned()];
    assert_eq!(all[..3], before, "every one, the owner's own too");
}

/// Verifies: [EXTENSION] RULES.md D2986. STATEMENT_LOG.RETAIN_DAYS removes
/// the entries that ended more days ago, by the database's clock, and 0
/// bounds no age. STATEMENT_LOG.RETAIN_BYTES removes the oldest until the
/// rest fit, and 0 bounds no size. Retention removes entries of a log
/// turned off too.
#[test]
fn retention_bounds_the_log_by_days_and_bytes() {
    let clock = Arc::new(FixedClock::at(DAY));
    let db = users(&clock);
    db.set_setting("STATEMENT_LOG.RETAIN_DAYS", &number(2)).unwrap();
    db.set_statement_log("ANN", true).unwrap();
    let ann = db.session("ANN");
    for (k, day) in [(1, 1), (2, 2), (3, 3)] {
        clock.set(day * DAY);
        exec(&ann, &format!("INSERT INTO T VALUES ({k})")).unwrap();
    }
    db.set_statement_log("ANN", false).unwrap();
    clock.set(4 * DAY);
    let texts = |db: &Database| db.statement_log().unwrap().iter().map(|(_, e)| e.text.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&db), ["INSERT INTO T VALUES (2)", "INSERT INTO T VALUES (3)"], "two days back, the bound kept");
    db.set_setting("STATEMENT_LOG.RETAIN_DAYS", &number(0)).unwrap();
    clock.set(400 * DAY);
    assert_eq!(texts(&db).len(), 2, "no bound by age");
    let one = i64::try_from(db.statement_log().unwrap()[1].1.bytes()).unwrap();
    db.set_setting("STATEMENT_LOG.RETAIN_BYTES", &number(one)).unwrap();
    assert_eq!(texts(&db), ["INSERT INTO T VALUES (3)"], "the newest fits exactly");
    db.set_setting("STATEMENT_LOG.RETAIN_BYTES", &number(0)).unwrap();
    db.set_statement_log("ANN", true).unwrap();
    exec(&ann, "INSERT INTO T VALUES (4)").unwrap();
    assert_eq!(texts(&db).len(), 2, "no bound by size");
}

/// The entries of `db`, each its position and its text.
fn entries(db: &Database) -> Vec<(u64, String)> {
    db.statement_log().unwrap().iter().map(|(at, e)| (*at, format!("{} {} {}", e.user, e.text, e.state.as_str()))).collect()
}

/// `users`' database kept in `dir`, its clock `clock`.
fn kept_in(dir: &Path, clock: &Arc<FixedClock>) -> Database {
    let db = open(dir, clock);
    // The clock reopened after a crash is the system's, long after the
    // entries' times.
    db.set_setting("STATEMENT_LOG.RETAIN_DAYS", &number(0)).unwrap();
    populated(&db);
    db
}

/// Verifies: [EXTENSION] RULES.md D2981, D2984, D2985. The entries, and
/// whether a log is on, are kept through a crash, replayed from their
/// records; through a checkpoint, from its image; and past it, the image's
/// and those after it each once. A log turned off stays off.
#[test]
fn the_log_is_kept_through_a_crash_and_a_checkpoint() {
    let scratch = Scratch::new("statement-log-reopen");
    let clock = Arc::new(FixedClock::at(DAY));
    let dir = scratch.path("db");
    let db = kept_in(&dir, &clock);
    db.set_statement_log("ANN", true).unwrap();
    db.set_statement_log("BOB", true).unwrap();
    exec(&db.session("ANN"), "INSERT INTO T VALUES (1)").unwrap();
    assert!(db.session("BOB").execute("INSERT INTO NOWHERE VALUES (1)", &mut Params::new()).is_err());
    db.set_statement_log("BOB", false).unwrap();
    let before = entries(&db);
    assert_eq!(before.len(), 2);
    drop(db);
    let (db, _) = crate::common::reopened_after_crash(&dir);
    assert_eq!(entries(&db), before, "replayed");
    assert!(db.logs_statements("ANN").unwrap() && !db.logs_statements("BOB").unwrap());
    db.checkpoint().unwrap();
    exec(&db.session("ANN"), "INSERT INTO T VALUES (2)").unwrap();
    let after = entries(&db);
    assert_eq!(after.len(), 3);
    drop(db);
    let (db, _) = crate::common::reopened_after_crash(&dir);
    assert_eq!(entries(&db), after, "the image's, and the one after it, each once");
    db.checkpoint().unwrap();
    db.close().unwrap();
    let db = open(&dir, &clock);
    assert_eq!(entries(&db), after, "from the image alone");
    assert!(db.logs_statements("ANN").unwrap());
}
