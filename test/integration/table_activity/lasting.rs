//! How long a table's counts last: through idle time, maintenance and
//! ALTER TABLE; carried by a rename; begun again by a table
//! made anew and by opening the database again; when they began; and of
//! partitions.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;

use super::{NOW, counts, owned, since};
use crate::common::{Scratch, rows};

/// Verifies: [EXTENSION] RULES.md D2683. A table's counts last as long as
/// it does while the database is open. They go on through maintenance of
/// an idle database, other tables made and dropped, ALTER
/// TABLE ADD COLUMN, which gives the table new storage, and TRUNCATE
/// TABLE, which deletes no row one at a time and counts none.
#[test]
fn counts_last_through_idle_time_and_alter_table() {
    let (db, _clock) = owned();
    let x = db.session("X");
    x.run("UPDATE T SET V = 'w' WHERE K = 1").unwrap();
    x.commit().unwrap();
    let kept = counts(&db, "T");
    db.maintain().unwrap();
    x.run("CREATE TABLE OTHER (K INTEGER)").unwrap();
    x.commit().unwrap();
    x.run("DROP TABLE OTHER RESTRICT").unwrap();
    x.commit().unwrap();
    assert_eq!(counts(&db, "T"), kept, "idle, maintained, others made and dropped");
    x.run("ALTER TABLE T ADD COLUMN W INTEGER").unwrap();
    x.commit().unwrap();
    assert_eq!(counts(&db, "T"), kept, "new storage, the same table");
    x.run("UPDATE T SET W = 1 WHERE K = 2").unwrap();
    x.commit().unwrap();
    assert_eq!(since(kept, counts(&db, "T")), [0, 0, 0, 1, 0], "counting on");
    let before = counts(&db, "U");
    x.run("TRUNCATE TABLE U").unwrap();
    x.commit().unwrap();
    assert_eq!(counts(&db, "U"), before, "emptied, no row deleted one at a time");
}

/// Verifies: [EXTENSION] RULES.md D2683. A table dropped and made again
/// under its name counts from 0, though its lock is the name's; a table
/// renamed keeps its counts under its new name.
#[test]
fn a_table_made_again_counts_from_zero_and_one_renamed_keeps_its_counts() {
    let (db, _clock) = owned();
    let x = db.session("X");
    x.run("DELETE FROM U WHERE K + 0 > 5").unwrap();
    x.commit().unwrap();
    assert_eq!(counts(&db, "U"), [1, 10, 10, 0, 5], "scanned, inserted and deleted");
    x.run("DROP TABLE U RESTRICT").unwrap();
    x.run("CREATE TABLE U (K INTEGER)").unwrap();
    x.commit().unwrap();
    assert_eq!(counts(&db, "U"), [0; 5], "made again");
    let t = counts(&db, "T");
    x.run("ALTER TABLE T RENAME TO T2").unwrap();
    x.commit().unwrap();
    assert_eq!(counts(&db, "T2"), t, "renamed");
}

/// When `table` of schema X began to be counted, as OWNER reads it.
fn began(db: &Database, table: &str) -> String {
    let sql = format!("SELECT COUNTING_SINCE FROM INFORMATION_SCHEMA.TABLE_ACTIVITY WHERE TABLE_SCHEMA = 'X' AND TABLE_NAME = '{table}'");
    rows(&db.session("OWNER"), &sql).unwrap().remove(0)
}

/// Verifies: [EXTENSION] RULES.md D2550, D2683. TABLE_ACTIVITY tells when
/// each table's counts began. A table dropped and made again later tells
/// the later time, and the others keep theirs. A table renamed keeps its
/// time with its counts. A clock given begins every table's at its own
/// time.
#[test]
fn a_tables_counts_tell_when_they_began() {
    let (db, clock) = owned();
    let x = db.session("X");
    let first = began(&db, "T");
    assert_eq!(began(&db, "U"), first, "both made as the clock stood");
    clock.set(NOW + 60_000_000);
    x.run("DROP TABLE U RESTRICT").unwrap();
    x.run("CREATE TABLE U (K INTEGER)").unwrap();
    x.commit().unwrap();
    let again = began(&db, "U");
    assert!(again > first, "made again a minute on: {again} after {first}");
    assert_eq!(began(&db, "T"), first, "T untouched");
    x.run("ALTER TABLE T RENAME TO T2").unwrap();
    x.commit().unwrap();
    assert_eq!(began(&db, "T2"), first, "renamed, its time kept");
    db.set_clock(Arc::new(FixedClock::at(NOW + 120_000_000)) as Arc<dyn turborel::clock::Clock>).unwrap();
    let given = began(&db, "T2");
    assert!(given > again, "begun by the clock given: {given}");
    assert_eq!(began(&db, "U"), given, "every table's alike");
}

/// Verifies: [EXTENSION] RULES.md D2683, D2550. The counts are kept in
/// memory alone. A database opened again from its files counts from 0,
/// its rows all there, and tells that its counts began as it was opened,
/// later than the table was made.
#[test]
fn counts_begin_again_as_the_database_is_opened() {
    let scratch = Scratch::new("table-activity-reopen");
    let dir = scratch.path("db");
    let made;
    {
        let db = Database::open(&dir).unwrap();
        db.set_clock(Arc::new(FixedClock::at(NOW)) as Arc<dyn turborel::clock::Clock>).unwrap();
        db.create_user("OWNER", b"x").unwrap();
        db.set_owner("OWNER").unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
        let x = db.session("X");
        x.run("INSERT INTO T VALUES (1), (2), (3)").unwrap();
        x.commit().unwrap();
        assert_eq!(counts(&db, "T"), [0, 0, 3, 0, 0]);
        made = began(&db, "T");
    }
    let db = Database::open(&dir).unwrap();
    assert_eq!(counts(&db, "T"), [0; 5], "opened again");
    let opened = began(&db, "T");
    assert!(opened > made, "begun as it was opened, {opened}, not as T was made, {made}");
    assert_eq!(rows(&db.session("X"), "SELECT COUNT(*) FROM T").unwrap(), ["3"]);
}

/// Verifies: [EXTENSION] RULES.md D2680. Each partition has its row of
/// its own counts, and a partitioned table's row sums its partitions'.
/// A scan of the partitioned table scans each partition, and a row
/// inserted through it is counted as the partition's that holds it.
#[test]
fn a_partitioned_tables_counts_sum_its_partitions() {
    let (db, _clock) = owned();
    let x = db.session("X");
    x.run("CREATE TABLE S (K INTEGER NOT NULL) PARTITION BY RANGE (K)").unwrap();
    x.run("CREATE TABLE S_LOW PARTITION OF S FOR VALUES FROM (0) TO (100)").unwrap();
    x.run("CREATE TABLE S_HIGH PARTITION OF S FOR VALUES FROM (100) TO (MAXVALUE)").unwrap();
    x.run("INSERT INTO S VALUES (1), (2), (150)").unwrap();
    assert_eq!(rows(&x, "SELECT MAX(K + 0) FROM S").unwrap(), ["150"]);
    x.commit().unwrap();
    assert_eq!(counts(&db, "S_LOW"), [1, 2, 2, 0, 0]);
    assert_eq!(counts(&db, "S_HIGH"), [1, 1, 1, 0, 0]);
    assert_eq!(counts(&db, "S"), [2, 3, 3, 0, 0], "the partitions summed");
}
