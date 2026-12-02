//! How long a table's counts last: through idle time, maintenance, a
//! checkpoint and ALTER TABLE; carried by a rename; begun again by a table
//! made anew and by opening the database again; and of partitions.

use turborel::db::Database;

use super::{counts, owned, since};
use crate::common::{Scratch, rows};

/// Verifies: [EXTENSION] RULES.md D2683. A table's counts last as long as
/// it does while the database is open. They go on through maintenance and
/// a checkpoint of an idle database, other tables made and dropped, ALTER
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
    db.checkpoint().unwrap();
    x.run("CREATE TABLE OTHER (K INTEGER)").unwrap();
    x.commit().unwrap();
    x.run("DROP TABLE OTHER").unwrap();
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
    x.run("DROP TABLE U").unwrap();
    x.run("CREATE TABLE U (K INTEGER)").unwrap();
    x.commit().unwrap();
    assert_eq!(counts(&db, "U"), [0; 5], "made again");
    let t = counts(&db, "T");
    x.run("ALTER TABLE T RENAME TO T2").unwrap();
    x.commit().unwrap();
    assert_eq!(counts(&db, "T2"), t, "renamed");
}

/// Verifies: [EXTENSION] RULES.md D2683. The counts are kept in memory
/// alone. A database opened again from its files counts from 0, its rows
/// all there.
#[test]
fn counts_begin_again_as_the_database_is_opened() {
    let scratch = Scratch::new("table-activity-reopen");
    let dir = scratch.path("db");
    {
        let db = Database::open(&dir).unwrap();
        db.create_user("OWNER", b"x").unwrap();
        db.set_owner("OWNER").unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
        let x = db.session("X");
        x.run("INSERT INTO T VALUES (1), (2), (3)").unwrap();
        x.commit().unwrap();
        assert_eq!(counts(&db, "T"), [0, 0, 3, 0, 0]);
    }
    let db = Database::open(&dir).unwrap();
    assert_eq!(counts(&db, "T"), [0; 5], "opened again");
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
