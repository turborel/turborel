//! \[EXTENSION\] The log of one user's statements in a group of replicas
//! (RULES.md D2981, D2984, D2988). Each entry is a record of the group's
//! log, synced before its statement's reply, so every member keeps it and
//! a failover loses none. A backup refuses a statement of a user whose
//! log is on, as it keeps no entry.

use std::sync::Arc;

use turborel::db::Database;
use turborel::error::Code;
use turborel_test_support::database::rows;
use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::Replicas;

use crate::common::make_vr;
use crate::databases::calm_plan;

/// The entries `db` keeps, each its user, text, times, SQLSTATE and rows,
/// oldest first.
fn entries(db: &Database) -> Vec<String> {
    let kept = db.statement_log().unwrap();
    assert!(kept.windows(2).all(|w| w[0].0 < w[1].0), "in order of position");
    kept.iter().map(|(_, e)| format!("{} {} {} {} {} {}", e.user, e.text, e.began, e.ended, e.state.as_str(), e.rows)).collect()
}

/// Verifies: [EXTENSION] RULES.md D2981, D2984, D2985, D2988. The entries
/// of ANN's statements, a refused one among them, made on the primary
/// before a checkpoint of its database and after it, are kept by each
/// backup, the one crashed and opened again from its files among them. A
/// backup refuses ANN's statement, a read too (-917), and keeps no entry
/// of it. The primary crashed, the backup promoted holds every entry
/// answered, takes ANN's next ones, and every replica then holds them.
#[test]
fn every_replica_keeps_the_log_through_a_failover() {
    let make: Make = Arc::new(make_vr);
    let mut group = Replicas::new(1, &calm_plan(), &make).unwrap();
    group.moments(50).unwrap();
    let first = group.database(0).unwrap();
    first.create_user("OWNER", b"x").unwrap();
    first.create_user("ANN", b"a").unwrap();
    first.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (K INTEGER)").unwrap();
    first.set_statement_log("ANN", true).unwrap();
    let ann = first.session("ANN");
    ann.run("INSERT INTO T VALUES (1)").unwrap();
    ann.commit().unwrap();
    first.checkpoint().unwrap();
    assert!(ann.run("INSERT INTO NOWHERE VALUES (1)").is_err());
    ann.rollback().unwrap();
    drop(ann);
    let answered = entries(&first);
    assert_eq!(answered.len(), 2);
    group.moments(50).unwrap();
    assert_eq!(entries(&group.database(1).unwrap()), answered, "replayed");
    let read = rows(&group.database(1).unwrap().session("ANN"), "SELECT K FROM T");
    assert_eq!(read, Err(Code::TransactionState), "a backup keeps no entry, so it runs not even a read");
    assert_eq!(entries(&group.database(1).unwrap()), answered);
    group.crash(2).unwrap();
    group.moments(300).unwrap();
    assert_eq!(entries(&group.database(2).unwrap()), answered, "opened again from its files");

    group.crash(0).unwrap();
    drop(first);
    group.moments(300).unwrap();
    let primary = group.primary().unwrap();
    assert_ne!(primary, 0, "a backup serves the next view");
    let serving = group.database(primary).unwrap();
    assert_eq!(entries(&serving), answered, "the failover lost none");
    assert!(serving.logs_statements("ANN").unwrap());
    let promoted = serving.session("ANN");
    promoted.run("INSERT INTO T VALUES (3)").unwrap();
    promoted.commit().unwrap();
    drop(promoted);
    let all = entries(&serving);
    assert_eq!(all.len(), 3);
    group.moments(300).unwrap();
    for index in 0..3 {
        assert_eq!(entries(&group.database(index).unwrap()), all, "replica {index}");
    }
}
