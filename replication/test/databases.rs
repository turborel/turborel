//! Real databases in the deterministic simulator (RULES.md D57). Each VR
//! replica has the crate's driver over a Turborel database kept in files.
//! The database follows its replica's log through the core's `Standby`
//! seam, and serves SQL while its replica is primary. It is opened again in
//! place once deposed, and from its last checkpoint once crashed. After
//! runs of faults at random, every backup must hold what the primary holds.
//! A backup promoted by a view change serves.

use std::ops::Range;
use std::sync::Arc;

use turborel::db::{SignIn, UserLimits};
use turborel::error::Code;
use turborel::value::Value;
use turborel_test_support::database::rows;
use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::plans;
use turborel_test_support::replication::sim::{
    AppendsReport, DatabaseReport, Faults, Plan, Replicas, Weather, simulate_appends, simulate_databases,
};

use crate::common::make_vr;

/// The seeds run. They are bounded, as each replica's database is a real one.
const SEEDS: Range<u64> = 0..40;
/// The seeds of the plan spreading reads over the members.
const SPREAD_SEEDS: Range<u64> = 0..20;
/// The seeds of the plan crashing the whole group at once.
const WHOLE_SEEDS: Range<u64> = 0..20;

/// A run with no fault at all, long enough never to end in a test.
pub(crate) fn calm_plan() -> Plan {
    let weather = Weather { drop: 0, duplicate: 0, delay: 3, late: 0, late_delay: 1 };
    let faults = Faults {
        weather,
        partition: 0,
        partition_moments: 1,
        crash: 0,
        down_moments: 20,
        disk_error: 0,
        lose_journal: 0,
        seed: 0,
        write_moments: 2,
        reconfigure: 0,
        hand_over: 0,
        disk_full: 0,
        full_moments: 1,
        moved: 0,
        stall: 0,
        stall_moments: 1,
        slow_sync: 0,
        slow_moments: 1,
        deaf: 0,
        deaf_moments: 1,
        whole: 0,
        parting: (0, 0),
    };
    Plan {
        replicas: 3,
        spares: 0,
        faulty: 0,
        calm: 1_u64 << 40,
        append: 0,
        tick_moments: 5,
        retain_bytes: u64::MAX,
        faults,
        spread: 0,
        plain: 0,
    }
}

/// Verifies: [DESIGN] RULES.md D57, D3806 [VRR §4.1] [VRR §4.2]. Groups of three
/// replicas each keep a real database driven by the crate's driver. They
/// meet frames delayed, lost, duplicated and reordered, partitions,
/// crashes and failing disks. Meanwhile the primary's database runs
/// transactions spanning moments, and the databases take checkpoints.
/// After the calm, every backup holds the committed log and what the
/// primary holds, the same rows, index entries and Information Schema.
/// The faults were met. They are commits in doubt, transactions left open
/// by a primary stopped, backups promoted, and checkpoints of following
/// databases. They are databases opened again from their files after a
/// crash, which lost the writes not synced, and journals lost and
/// recovered, a database whose journal was lost keeping its files and
/// awaiting its group's state (RULES.md D3806). They are state transfers,
/// and reads served by backups, each holding its snapshot a while.
#[test]
fn backups_hold_what_the_primary_holds() {
    let make: Make = Arc::new(make_vr);
    let mut reports: Vec<DatabaseReport> = Vec::new();
    let mut failures = Vec::new();
    for seed in SEEDS {
        match simulate_databases(seed, &plans::databases(), &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    assert!(reports.iter().all(|r| r.compared == 2 && r.committed > 0), "{reports:?}");
    let met = |f: fn(&DatabaseReport) -> bool| reports.iter().filter(|&r| f(r)).count();
    let (doubted, interrupted, promoted) = (met(|r| r.in_doubt > 0), met(|r| r.interrupted > 0), met(|r| r.promoted > 0));
    assert!(doubted > 0 && interrupted > 0 && promoted > 0, "faults hardly met: {doubted} {interrupted} {promoted}");
    let (checkpointed, reopened) = (met(|r| r.following_checkpoints > 0), met(|r| r.reopened > 0));
    assert!(checkpointed > 0 && reopened > 0, "recovery hardly met: {checkpointed} {reopened}");
    let (lost, transferred, read) =
        (met(|r| r.replication.journals_lost > 0), met(|r| r.replication.transfers > 0), met(|r| r.backup_reads > 0));
    assert!(lost > 0 && transferred > 0 && read > 0, "journals lost, transfers and backup reads hardly met: {lost} {transferred} {read}");
    assert!(met(|r| r.awaited > 0) > 0, "no database awaited its group's state, its journal lost");
}

/// Verifies: [DESIGN] RULES.md D3803, D3800, D3801, D3802, D57 [VRR §4.2];
/// R-TEST-11. Groups of three real databases keeping little of the log
/// are crashed whole, every replica at once, each losing the writes its
/// disk had not made durable, through the faults of `databases`. Each
/// time the group serves again, and after the calm its primary holds the
/// committed log and every backup what the primary holds. Replicas
/// started again fetch the states of others.
#[test]
fn a_group_crashed_whole_serves_again_with_what_it_committed() {
    let make: Make = Arc::new(make_vr);
    let mut reports: Vec<DatabaseReport> = Vec::new();
    let mut failures = Vec::new();
    for seed in WHOLE_SEEDS {
        match simulate_databases(seed, &plans::whole(), &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    let met = |f: fn(&DatabaseReport) -> bool| reports.iter().filter(|&r| f(r)).count();
    let (wholes, transferred) = (met(|r| r.replication.wholes > 0), met(|r| r.replication.transfers > 0));
    assert!(wholes > 0 && transferred > 0, "whole crashes and transfers hardly met: {wholes} {transferred}");
}

/// Verifies: [EXTENSION] RULES.md D1511, D1512, D1514, D1519; R-TEST-11.
/// Through the faults of real databases, a reader on the primary reads
/// spread over the members beside the writers, and its rows are those it
/// reads alone in the same snapshot. Members asked are behind, cut off,
/// declining, failing a morsel or lost midway, and the group's databases
/// still converge. A run is made again from its seed.
#[test]
fn spread_reads_answer_as_reads_alone_through_faults() {
    let make: Make = Arc::new(make_vr);
    let mut reports: Vec<DatabaseReport> = Vec::new();
    let mut failures = Vec::new();
    for seed in SPREAD_SEEDS {
        match simulate_databases(seed, &plans::spreading(), &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    let sum = |f: fn(&DatabaseReport) -> u64| reports.iter().map(f).sum::<u64>();
    let (reads, links) = (sum(|r| r.spread_reads), sum(|r| r.spread_links));
    let faults: Vec<u64> = (0..4).map(|k| reports.iter().map(|r| r.spread_faults[k]).sum()).collect();
    assert!(reads > 0 && links > 0 && faults.iter().all(|&f| f > 0), "spread reads {reads}, links {links}, faults {faults:?}");
    assert_eq!(simulate_databases(3, &plans::spreading(), &make).unwrap(), reports[3], "the run of seed 3 made again");
}

/// Verifies: [DESIGN] RULES.md D57, R-TEST-5. A run of real databases is
/// made again exactly from its seed.
#[test]
fn a_seed_makes_its_run_of_databases_again() {
    let make: Make = Arc::new(make_vr);
    let first = simulate_databases(3, &plans::databases(), &make).unwrap();
    assert_eq!(simulate_databases(3, &plans::databases(), &make).unwrap(), first);
}

/// Verifies: [DESIGN] RULES.md D57 [VRR §4.2]. A view change promoting a
/// backup. The primary's database commits rows and leaves a transaction
/// open, whose records its backups are given. The primary crashes. A
/// backup's replica is the next view's primary. Its database, promoted,
/// has ended the transaction left open and serves. It commits a row, which
/// the other replicas' databases, the crashed one made again among them,
/// then hold, as they hold all it holds.
#[test]
fn a_promoted_backup_serves() {
    let make: Make = Arc::new(make_vr);
    let mut group = Replicas::new(1, &calm_plan(), &make).unwrap();
    group.moments(50).unwrap();
    assert_eq!(group.primary(), Some(0));
    let first = group.database(0).unwrap();
    first.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V INTEGER)").unwrap();
    let s = first.session("APP");
    s.run("INSERT INTO T VALUES (1, 10)").unwrap();
    s.run("INSERT INTO T VALUES (2, 20)").unwrap();
    s.commit().unwrap();
    s.run("INSERT INTO T VALUES (3, 30)").unwrap();
    group.moments(50).unwrap();
    assert_eq!(rows(&group.database(1).unwrap().session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);

    group.crash(0).unwrap();
    drop((s, first));
    group.moments(300).unwrap();
    let primary = group.primary().unwrap();
    assert_ne!(primary, 0, "a backup serves the next view");
    let serving = group.database(primary).unwrap();
    let writer = serving.session("APP");
    assert_eq!(rows(&writer, "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"], "the transaction left open ended");
    writer.run("INSERT INTO T VALUES (4, 40)").unwrap();
    writer.commit().unwrap();
    group.moments(300).unwrap();
    let report = group.compare().unwrap();
    assert_eq!((report.compared, report.promoted), (2, 1));
    assert_eq!(rows(&group.database(0).unwrap().session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2", "4"]);
}

/// Verifies: [EXTENSION] RULES.md D74, D57. A CHECK calling a geometry
/// routine, made on the primary by a session whose SQL.FUNCTION_CALLS is
/// ON while the database's is OFF, is replayed by each backup and bound
/// again there as made. Promoted by a view change, a backup checks it in
/// sessions that take no such call themselves.
#[test]
fn a_promoted_backup_checks_a_geometry_check() {
    let make: Make = Arc::new(make_vr);
    let mut group = Replicas::new(1, &calm_plan(), &make).unwrap();
    group.moments(50).unwrap();
    let first = group.database(0).unwrap();
    first.set_setting("SQL.FUNCTION_CALLS", &Value::Char("OFF".into())).unwrap();
    first.schema("CREATE SCHEMA AUTHORIZATION APP").unwrap();
    let s = first.session("APP");
    s.run("SET SQL.FUNCTION_CALLS = 'ON'").unwrap();
    s.run("CREATE TABLE G (K INTEGER, P ST_POINT CHECK (ST_X(P) >= 0))").unwrap();
    s.commit().unwrap();
    s.run("INSERT INTO G VALUES (1, NEW ST_POINT(1, 1))").unwrap();
    s.commit().unwrap();
    group.moments(50).unwrap();
    let backup = group.database(1).unwrap().session("APP");
    assert_eq!(rows(&backup, "SELECT K FROM G").unwrap(), ["1"]);
    assert_eq!(rows(&backup, "SELECT ST_X(P) FROM G"), Err(Code::Syntax), "the database's setting followed");

    group.crash(0).unwrap();
    drop((backup, s, first));
    group.moments(300).unwrap();
    let primary = group.primary().unwrap();
    assert_ne!(primary, 0, "a backup serves the next view");
    let writer = group.database(primary).unwrap().session("APP");
    let refused = writer.run("INSERT INTO G VALUES (2, NEW ST_POINT(-1, 1))").unwrap_err();
    assert_eq!(refused.code, Code::Constraint, "{refused:?}");
    writer.rollback().unwrap();
    writer.run("INSERT INTO G VALUES (3, NEW ST_POINT(3, 1))").unwrap();
    writer.commit().unwrap();
    group.moments(300).unwrap();
    assert_eq!(group.compare().unwrap().compared, 2);
    assert_eq!(rows(&group.database(0).unwrap().session("APP"), "SELECT K FROM G ORDER BY K").unwrap(), ["1", "3"]);
}

/// Verifies: [EXTENSION] RULES.md D1485, D1486, D57. A user's limits, set
/// on the primary before a checkpoint of its database and changed after
/// it, are replayed by each backup, the one crashed and opened again from
/// its files among them. Promoted by a view change, a backup refuses BOB's
/// statement past its STATEMENT LIMIT of 0 (SQLCODE -918), and runs it once
/// its owner takes the limit away, which the other replicas then hold.
#[test]
fn a_promoted_backup_enforces_the_users_limits() {
    let make: Make = Arc::new(make_vr);
    let mut group = Replicas::new(1, &calm_plan(), &make).unwrap();
    group.moments(50).unwrap();
    let first = group.database(0).unwrap();
    first.create_user("OWNER", b"x").unwrap();
    first.set_owner("OWNER").unwrap();
    let limited = UserLimits { connections: Some(3), statements: Some(1), workers: None };
    first.create_user_limited("BOB", b"x", limited).unwrap();
    first.checkpoint().unwrap();
    let lowered = UserLimits { statements: Some(0), workers: Some(2), ..limited };
    first.set_user_limits("BOB", lowered).unwrap();
    group.moments(50).unwrap();
    assert_eq!(group.database(1).unwrap().user_limits("BOB").unwrap(), lowered, "replayed");
    group.crash(2).unwrap();
    group.moments(300).unwrap();
    assert_eq!(group.database(2).unwrap().user_limits("BOB").unwrap(), lowered, "opened again from its files");

    group.crash(0).unwrap();
    drop(first);
    group.moments(300).unwrap();
    let primary = group.primary().unwrap();
    assert_ne!(primary, 0, "a backup serves the next view");
    let serving = group.database(primary).unwrap();
    let bob = serving.session("BOB");
    assert_eq!(bob.open_cursor("VALUES 1").err().map(|e| e.code), Some(Code::Resources), "past its STATEMENT LIMIT");
    serving.session("OWNER").run("ALTER USER BOB NO STATEMENT LIMIT").unwrap();
    assert_eq!(rows(&bob, "VALUES 1").unwrap(), ["1"]);
    group.moments(300).unwrap();
    let taken = UserLimits { statements: None, ..lowered };
    for index in 0..3 {
        assert_eq!(group.database(index).unwrap().user_limits("BOB").unwrap(), taken, "replica {index}");
    }
}

/// Verifies: [EXTENSION] RULES.md D2730, D2731, D57. How users sign in,
/// set on the primary before a checkpoint of its database and changed
/// after it, is replayed by each backup, the one crashed and opened again
/// from its files among them. Promoted by a view change, a backup has no
/// password to check for the certificate user, takes no certificate for
/// the password user, and changes a user as its owner says, which the
/// other replicas then hold.
#[test]
fn every_replica_keeps_how_users_sign_in() {
    let make: Make = Arc::new(make_vr);
    let mut group = Replicas::new(1, &calm_plan(), &make).unwrap();
    group.moments(50).unwrap();
    let first = group.database(0).unwrap();
    first.create_user("OWNER", b"x").unwrap();
    first.create_user("PAT", b"p").unwrap();
    first.create_user("CARL", b"c").unwrap();
    first.checkpoint().unwrap();
    first.set_sign_in("CARL", SignIn::Certificate, None).unwrap();
    group.moments(50).unwrap();
    assert_eq!(group.database(1).unwrap().sign_in("CARL").unwrap(), Some(SignIn::Certificate), "replayed");
    group.crash(2).unwrap();
    group.moments(300).unwrap();
    assert_eq!(group.database(2).unwrap().sign_in("CARL").unwrap(), Some(SignIn::Certificate), "opened again from its files");

    group.crash(0).unwrap();
    drop(first);
    group.moments(300).unwrap();
    let primary = group.primary().unwrap();
    assert_ne!(primary, 0, "a backup serves the next view");
    let serving = group.database(primary).unwrap();
    assert_eq!(serving.password_verifier("CARL").unwrap(), None, "no password to check");
    assert!(!serving.signs_in_by_certificate("PAT").unwrap(), "no certificate taken");
    serving.set_sign_in("PAT", SignIn::PasswordOrCertificate, None).unwrap();
    group.moments(300).unwrap();
    for index in 0..3 {
        let db = group.database(index).unwrap();
        let ways = (db.sign_in("PAT").unwrap(), db.sign_in("CARL").unwrap(), db.sign_in("OWNER").unwrap());
        assert_eq!(ways, (Some(SignIn::PasswordOrCertificate), Some(SignIn::Certificate), Some(SignIn::Password)), "replica {index}");
        assert_eq!(db.password_verifier("CARL").unwrap(), None, "replica {index}");
    }
}

/// Verifies: [EXTENSION] RULES.md D2741, D2743, D57. The grants of
/// USER_ADMIN, made on the primary before a checkpoint of its database and
/// revoked after it, and a user a holder made, are replayed by each backup,
/// the one crashed and opened again from its files among them. Promoted by
/// a view change, a backup lets the holder drop the user it made and
/// refuses it the owner (SQLSTATE 42T01), and every replica then holds
/// what it did.
#[test]
fn every_replica_keeps_the_holders_of_user_admin() {
    let make: Make = Arc::new(make_vr);
    let mut group = Replicas::new(1, &calm_plan(), &make).unwrap();
    group.moments(50).unwrap();
    let first = group.database(0).unwrap();
    for user in ["OWNER", "ADM", "ADM2", "CAROL"] {
        first.create_user(user, b"x").unwrap();
    }
    let owner = first.session("OWNER");
    owner.run("GRANT USER_ADMIN TO adm, adm2").unwrap();
    owner.commit().unwrap();
    first.checkpoint().unwrap();
    owner.run("REVOKE USER_ADMIN FROM adm2 CASCADE").unwrap();
    owner.commit().unwrap();
    drop(owner);
    first.session("ADM").run("CREATE USER svc CERTIFICATE").unwrap();
    group.moments(50).unwrap();
    assert_eq!(held(&group, 1), (vec![false, true, false, false], true), "replayed");
    group.crash(2).unwrap();
    group.moments(300).unwrap();
    assert_eq!(held(&group, 2), (vec![false, true, false, false], true), "opened again from its files");

    group.crash(0).unwrap();
    drop(first);
    group.moments(300).unwrap();
    let primary = group.primary().unwrap();
    assert_ne!(primary, 0, "a backup serves the next view");
    let adm = group.database(primary).unwrap().session("ADM");
    adm.run("DROP USER svc").unwrap();
    assert_eq!(adm.run("ALTER USER owner PASSWORD 'p'").unwrap_err().sqlstate().as_str(), "42T01");
    drop(adm);
    group.moments(300).unwrap();
    for index in 0..3 {
        assert_eq!(held(&group, index), (vec![false, true, false, false], false), "replica {index}");
    }
}

/// Which of OWNER, ADM, ADM2 and CAROL hold USER_ADMIN in the database of
/// replica `index` of `group`, which is up, and whether SVC is a user.
fn held(group: &Replicas, index: usize) -> (Vec<bool>, bool) {
    let db = group.database(index).unwrap();
    let holders: Vec<bool> = ["OWNER", "ADM", "ADM2", "CAROL"].iter().map(|u| db.holds_user_admin(u).unwrap()).collect();
    (holders, db.is_user("SVC").unwrap())
}

/// The seeds of list appends run, each a group of five real databases.
const APPEND_SEEDS: Range<u64> = 0..6;

/// Verifies: [DESIGN] RULES.md D25, D57, D1429. Groups of five real
/// databases take list appends at SERIALIZABLE on their primary while the
/// disks of a minority of the members fill a while, their journals and
/// their databases' files failing. Each such replica is started again in
/// place, not crashed, and tried again while its disk is full. After the
/// calm every member serves again, takes logins and holds what the
/// primary holds, and the history of the appends is serializable: no
/// committed append lost, none rolled back shown, every read a prefix of
/// its list, and no cycle in the order the lists and reads give.
/// Regression test (R-TEST-7). A member created with its group, whose
/// disk filled, was refused each try to open its database again in place
/// after the first, and never served again.
#[test]
fn appends_stay_serializable_as_a_minoritys_disks_fill() {
    let make: Make = Arc::new(make_vr);
    let mut reports: Vec<AppendsReport> = Vec::new();
    let mut failures = Vec::new();
    for seed in APPEND_SEEDS {
        match simulate_appends(seed, &plans::filling(), &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    let replication = |r: &AppendsReport| r.databases.replication;
    assert!(reports.iter().all(|r| r.committed > 0 && r.databases.compared == 4), "{reports:?}");
    let (filled, restarted) =
        (reports.iter().filter(|r| replication(r).fills > 0).count(), reports.iter().filter(|r| replication(r).restarts > 0).count());
    assert!(filled == reports.len() && restarted > 0, "disks hardly filled: {filled} {restarted}");
}
