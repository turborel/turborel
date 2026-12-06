//! The hints index entries carry to their rows' leaves (RULES.md D500,
//! D3715 to D3718). After each way rows and their entries are written, a
//! read of a row by its key is answered at the leaf its entry names, as
//! TABLE_ACTIVITY's HINTS_ columns count it. Rows inserted together, by
//! many rows of values, a query, a bulk copy and MERGE. Entries made apart
//! from their rows, by a load's end, CREATE INDEX, recovery and a
//! follower's replay. Entries a rolled back DELETE leaves and those an
//! update keeps of a row it moved.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Opened, Session};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::log::{Lsn, MemoryLog};
use turborel::params::Load;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::{Scratch, reopened_after_crash, rows};
use crate::following::{Given, give, last, primary};

/// The rows each test writes. Far more than the sixteen leaves a thread
/// notes, and enough for many leaves.
const ROWS: i64 = 3000;

/// Every 97th key, the keys read back.
fn sampled() -> impl Iterator<Item = i64> {
    (0..ROWS).step_by(97)
}

/// S.T, of a primary key K and a long V, and S.SRC like it, their
/// maintenance run only as a test asks.
fn table() -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION S
           CREATE TABLE T (K INTEGER PRIMARY KEY, N INTEGER, V CHARACTER VARYING(300))
           CREATE TABLE SRC (K INTEGER PRIMARY KEY, N INTEGER, V CHARACTER VARYING(300))",
    )
    .unwrap();
    db
}

/// The value of V of row `k`, distinct and a hundred characters long.
fn long(k: i64) -> String {
    format!("v{k:06}{}", "x".repeat(93))
}

/// An INSERT into `table` of rows `from..to`, each of N 0 and V `long`.
fn values(table: &str, (from, to): (i64, i64)) -> String {
    let each: Vec<String> = (from..to).map(|k| format!("({k}, 0, '{}')", long(k))).collect();
    format!("INSERT INTO {table} VALUES {}", each.join(", "))
}

/// HINTS_FOUND, HINTS_MOVED, HINTS_MISSED and HINTS_ABSENT of `table` of
/// `schema`, as `s` reads them.
fn hints(s: &Session, (schema, table): (&str, &str)) -> [u64; 4] {
    let sql = format!(
        "SELECT HINTS_FOUND, HINTS_MOVED, HINTS_MISSED, HINTS_ABSENT FROM INFORMATION_SCHEMA.TABLE_ACTIVITY \
         WHERE TABLE_SCHEMA = '{schema}' AND TABLE_NAME = '{table}'"
    );
    let got = rows(s, &sql).unwrap();
    let counts: Vec<u64> = got[0].split(',').map(|c| c.trim().parse().unwrap_or_else(|_| panic!("{sql}: {got:?}"))).collect();
    [counts[0], counts[1], counts[2], counts[3]]
}

/// What the hints of `table` counted of the reads `read` makes in `s`.
fn counted(s: &Session, table: (&str, &str), read: impl FnOnce(&Session)) -> [u64; 4] {
    let before = hints(s, table);
    read(s);
    let after = hints(s, table);
    [0, 1, 2, 3].map(|i| after[i] - before[i])
}

/// Reads row `k` of `table` by its key K in `s`, which must hold it.
fn read_key(s: &Session, table: &str, k: i64) {
    assert_eq!(rows(s, &format!("SELECT K FROM {table} WHERE K = {k}")).unwrap(), [k.to_string()], "{table} {k}");
}

/// Shows each sampled row of `table` of `schema` read by its key in `s`
/// answered at its entry's hint, none of a hint missing or missed. A
/// split of the rightmost leaf moves a row right of its hint, which the
/// read follows (RULES.md D500).
fn answered_at_hints(s: &Session, (schema, table): (&str, &str), what: &str) {
    let [found, _, missed, absent] = counted(s, (schema, table), |s| sampled().for_each(|k| read_key(s, table, k)));
    assert_eq!((missed, absent), (0, 0), "{what}: no hint missed or missing");
    assert!(found >= u64::try_from(sampled().count()).unwrap(), "{what}: each read answered at its hint, {found}");
}

/// Verifies: [DESIGN] RULES.md D3715, D3718. Rows of one INSERT of many
/// rows of values, and of an INSERT of a query, go to their table a batch
/// at a time before any goes to an index. Each read by the primary key
/// afterwards is answered at its entry's hint. Regression test (R-TEST-7).
/// Without the fix every row of a batch but its last sixteen had its
/// note pushed out before its entry was written, and its entry held no
/// hint, so the reads counted HINTS_ABSENT and each descended the tree.
#[test]
fn rows_inserted_together_carry_their_leaves() {
    let db = table();
    let s = db.session("S");
    s.run(&values("T", (0, ROWS))).unwrap();
    s.commit().unwrap();
    answered_at_hints(&s, ("S", "T"), "many rows of values");

    let db = table();
    let s = db.session("S");
    s.run(&values("SRC", (0, ROWS))).unwrap();
    s.run("INSERT INTO T SELECT K, N, V FROM SRC").unwrap();
    s.commit().unwrap();
    answered_at_hints(&s, ("S", "T"), "INSERT of a query");
}

/// Verifies: [DESIGN] RULES.md D3715. A bulk copy's executions of 500
/// rows each, committed after each as a load script does, and the inserts
/// of a MERGE, leave each primary key entry its row's leaf. Regression
/// test (R-TEST-7). Without the fix the entries of all but the last
/// sixteen rows of each execution and of the MERGE held no hint.
#[test]
fn rows_copied_and_merged_carry_their_leaves() {
    let db = table();
    let s = db.session("S");
    let p = s.prepare("INSERT INTO T (K, N, V) VALUES (?, ?, ?)").unwrap();
    for from in (0..ROWS).step_by(500) {
        let given = (from..from + 500).map(|k| vec![int(k), int(0), Value::Char(long(k).into())]).collect::<Vec<_>>();
        s.execute_prepared_rows(&p, &given, Load::Alone).unwrap();
        s.commit().unwrap();
    }
    answered_at_hints(&s, ("S", "T"), "bulk copy");

    let db = table();
    let s = db.session("S");
    s.run(&values("SRC", (0, ROWS))).unwrap();
    s.run("MERGE INTO T USING SRC ON T.K = SRC.K WHEN NOT MATCHED THEN INSERT (K, N, V) VALUES (SRC.K, SRC.N, SRC.V)").unwrap();
    s.commit().unwrap();
    answered_at_hints(&s, ("S", "T"), "MERGE");
}

/// The integer `k`.
fn int(k: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(k), 0))
}

/// Verifies: [DESIGN] RULES.md D3716, D532. A load of executions past a
/// batch holds back its non-unique index's entries and builds them as it
/// ends. Each read through that index is answered at its entry's hint.
/// Regression test (R-TEST-7). Without the fix the entries built at the
/// load's end took a hint only of the few rows the thread had noted last.
#[test]
fn a_loads_held_back_index_carries_the_leaves() {
    let db = table();
    db.create_index("T_N", "S.T", &["N"], "btree").unwrap();
    let s = db.session("S");
    let p = s.prepare("INSERT INTO T (K, N, V) VALUES (?, ?, ?)").unwrap();
    let given = |from: i64, to: i64| (from..to).map(|k| vec![int(k), int(k + 100_000), Value::Char(long(k).into())]).collect::<Vec<_>>();
    s.execute_prepared_rows(&p, &given(0, ROWS - 500), Load::Going).unwrap();
    s.execute_prepared_rows(&p, &given(ROWS - 500, ROWS), Load::Ending).unwrap();
    s.commit().unwrap();
    answered_at_hints(&s, ("S", "T"), "primary key of a load");
    let by_n = |s: &Session| {
        for k in sampled() {
            assert_eq!(rows(s, &format!("SELECT K FROM T WHERE N = {}", k + 100_000)).unwrap(), [k.to_string()]);
        }
    };
    let [found, _, missed, absent] = counted(&s, ("S", "T"), by_n);
    assert_eq!((missed, absent), (0, 0), "the held-back index's entries carry their leaves");
    assert!(found >= u64::try_from(sampled().count()).unwrap(), "{found}");
}

/// Verifies: [DESIGN] RULES.md D500, D3715. An index made after its table
/// is filled, from a scan of it, and the entries a rolled back DELETE
/// leaves, each give their rows' leaves.
#[test]
fn an_index_made_and_a_delete_undone_keep_the_leaves() {
    let db = table();
    let s = db.session("S");
    s.run(&values("T", (0, ROWS))).unwrap();
    s.commit().unwrap();
    db.create_index("T_V", "S.T", &["V"], "btree").unwrap();
    let by_v = |s: &Session| {
        for k in sampled() {
            assert_eq!(rows(s, &format!("SELECT K FROM T WHERE V = '{}'", long(k))).unwrap(), [k.to_string()]);
        }
    };
    let [found, _, missed, absent] = counted(&s, ("S", "T"), by_v);
    assert_eq!((missed, absent), (0, 0), "CREATE INDEX");
    assert!(found >= u64::try_from(sampled().count()).unwrap(), "{found}");

    s.run("DELETE FROM T WHERE K < 1500").unwrap();
    s.rollback().unwrap();
    answered_at_hints(&s, ("S", "T"), "DELETE undone");
}

/// T of `ROWS` rows, each made ten times longer after they were all in,
/// so their leaves split and rows the splits moved after their own update
/// are read through stale hints.
fn split_by_updates() -> Database {
    let db = table();
    let s = db.session("S");
    let short: Vec<String> = (0..ROWS).map(|k| format!("({k}, 0, 'v')")).collect();
    s.run(&format!("INSERT INTO T VALUES {}", short.join(", "))).unwrap();
    s.commit().unwrap();
    s.run(&format!("UPDATE T SET V = '{}'", "y".repeat(100))).unwrap();
    s.commit().unwrap();
    db.maintain().unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md D3717, D3718. After rows split their
/// leaves, an update of each sampled row by its key makes it three times
/// longer again, so many move to another leaf as their own update splits
/// theirs. The update keeps its entry and gives it the leaf it put the row
/// in, after which its read is answered at the hint. Regression test
/// (R-TEST-7). Without the fix a kept entry was never given its row's new
/// leaf.
#[test]
fn an_update_of_a_moved_row_gives_its_kept_entry_the_leaf() {
    let db = split_by_updates();
    let s = db.session("S");
    let longer = "z".repeat(300);
    for k in sampled() {
        s.run(&format!("UPDATE T SET N = N + 1, V = '{longer}' WHERE K = {k}")).unwrap();
        s.commit().unwrap();
        let [found, moved, missed, absent] = counted(&s, ("S", "T"), |s| read_key(s, "T", k));
        assert_eq!((found, moved, missed, absent), (1, 0, 0, 0), "{k}: its entry took its leaf");
    }
}

/// Verifies: [DESIGN] RULES.md D3870, D3718. After rows split their leaves,
/// the first read of each sampled row by its key that meets a stale hint
/// finds the row past it and gives the entry the row's leaf. So a second
/// read of every one is answered at its hint, none moved or missed. Of
/// direct statements, read by a search, and of a prepared one, read by the
/// index's own probe of a whole key. Regression test (R-TEST-7). Without
/// the fix a hint stale after a split stayed stale until its row was
/// written again, and every read of the row followed a link or went down
/// the tree.
#[test]
fn a_read_past_a_stale_hint_mends_it() {
    let direct = |s: &Session, k: i64| read_key(s, "T", k);
    let db = split_by_updates();
    mended(&db.session("S"), &sampled().collect::<Vec<_>>(), direct);
    let db = split_by_updates();
    let s = db.session("S");
    let read = s.prepare("SELECT K FROM T WHERE K = ?").unwrap();
    mended(&s, &sampled().collect::<Vec<_>>(), |s, k| {
        let mut cursor = s.open_prepared(&read, &[int(k)]).unwrap();
        assert!(cursor.fetch().unwrap().is_some(), "{k}");
    });
}

/// Verifies: [DESIGN] RULES.md D3870, D3718. Every row of T but those
/// sampled is deleted and collected, so the leaves left sparse are taken
/// out and the rows kept are moved into others. A read of each kept row
/// whose hint names a leaf taken out goes down the tree, counted missed,
/// and gives its entry the row's leaf, so a second read is answered at
/// its hint. Regression test (R-TEST-7). Without the fix a hint left by
/// deletes was missed by every read of its row until the row was written
/// again.
#[test]
fn a_read_past_a_hint_deletes_left_mends_it() {
    let db = table();
    let s = db.session("S");
    let rows: Vec<String> = (0..ROWS).map(|k| format!("({k}, 0, '{}')", "v".repeat(100))).collect();
    s.run(&format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
    s.commit().unwrap();
    s.run("DELETE FROM T WHERE MOD(K, 97) <> 0").unwrap();
    s.commit().unwrap();
    db.maintain().unwrap();
    db.maintain().unwrap();
    mended(&s, &sampled().collect::<Vec<_>>(), |s, k| read_key(s, "T", k));
}

/// Verifies: [DESIGN] RULES.md D3870, D3871, D3718. Two sessions on
/// threads of their own insert rows one at a time by turns, as order entry
/// does, each row's entry taking the leaf its row went into. Each thread's
/// rows go to the right edge of the range of row ids it was given, and the
/// turns break the run of inserts a leaf keeps, so the leaf both ranges
/// begin in splits by halves and moves the rows above its middle right of
/// their hints. A read of each row past its stale hint gives its entry the
/// row's leaf, so a second read of every row is answered at its hint.
/// Regression test (R-TEST-7). Without the fix a hint left stale by
/// appends stayed stale until its row was written again.
#[test]
fn a_read_past_a_hint_appends_left_mends_it() {
    let db = table();
    let turns = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for part in 0..2_i64 {
            let (db, turns) = (&db, &turns);
            scope.spawn(move || by_turns(db, turns, part));
        }
    });
    let every: Vec<i64> = (0..ROWS).collect();
    mended(&db.session("S"), &every, |s, k| read_key(s, "T", k));
}

/// Inserts the rows of T whose keys leave `part` over two, one at a time
/// in a session of its own, by `turns` with the other part, part 0 first
/// in each turn.
fn by_turns(db: &Database, turns: &std::sync::Barrier, part: i64) {
    let s = db.session("S");
    for k in (part..ROWS).step_by(2) {
        if part == 0 {
            insert_one(&s, k);
        }
        turns.wait();
        if part == 1 {
            insert_one(&s, k);
        }
        turns.wait();
    }
}

/// Inserts row `k` of T in `s` and commits it.
fn insert_one(s: &Session, k: i64) {
    s.run(&format!("INSERT INTO T VALUES ({k}, 0, '{}')", "a".repeat(60))).unwrap();
    s.commit().unwrap();
}

/// Shows the rows of T of `keys` read twice by `read`, the first time some
/// past stale hints and the second all at their hints.
fn mended(s: &Session, keys: &[i64], read: impl Fn(&Session, i64)) {
    let [_, moved, missed, _] = counted(s, ("S", "T"), |s| keys.iter().for_each(|&k| read(s, k)));
    assert!(moved + missed > 0, "splits left some hints stale");
    let [found, moved, missed, absent] = counted(s, ("S", "T"), |s| keys.iter().for_each(|&k| read(s, k)));
    assert_eq!((moved, missed, absent), (0, 0, 0), "each stale hint mended by the read before");
    assert!(found >= u64::try_from(keys.len()).unwrap(), "{found}");
}

/// Verifies: [DESIGN] RULES.md D3716, D25. A database crashed after its
/// rows were committed is recovered from its log, each index mended from
/// the rows the log names. Each read by the primary key is answered at its
/// entry's hint. Regression test (R-TEST-7). Without the fix the mend
/// took each row's hint from the thread's notes, which its read of the
/// row never made, and no entry held one.
#[test]
fn entries_mended_by_recovery_carry_the_leaves() {
    let scratch = Scratch::new("row-hints-crash");
    let dir = scratch.path("db");
    let (crashed, _) = reopened_after_crash(&dir);
    crashed.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER PRIMARY KEY, N INTEGER, V CHARACTER VARYING(300))").unwrap();
    let s = crashed.session("S");
    s.run(&values("T", (0, ROWS))).unwrap();
    s.commit().unwrap();
    let (db, opened) = reopened_after_crash(&dir);
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    answered_at_hints(&db.session("S"), ("S", "T"), "recovered");
    drop((db, s, crashed));
}

/// A database opened from `fs` at /db to follow `log`, and through where
/// it holds the log.
fn following(fs: &Arc<dyn FileSystem>, log: &Arc<MemoryLog>) -> (Database, Lsn) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    let holds = db.open_following(fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    (db, holds)
}

/// Verifies: [DESIGN] RULES.md D3716, D57. A follower replays its
/// primary's rows, mending its indexes from them, and each read by the
/// unique key on it is answered at its entry's hint. Opened again from its
/// checkpoint, its state installed from its files, they still are.
/// Regression test (R-TEST-7). Without the fix the replay's mend gave no
/// entry a hint.
#[test]
fn entries_a_follower_replays_carry_the_leaves() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log = Arc::new(MemoryLog::new());
    let primary = primary(&log);
    let (db, holds) = following(&fs, &log);
    let p = primary.session("APP");
    let each: Vec<String> = (10..ROWS).map(|k| format!("({k}, 'r{}')", k % 1000)).collect();
    p.run(&format!("INSERT INTO T VALUES {}", each.join(", "))).unwrap();
    p.commit().unwrap();
    give(&db, &log, holds, last(&log));
    let read = |db: &Database, what: &str| {
        let s = db.session("APP");
        let [found, _, missed, absent] = counted(&s, ("APP", "T"), |s| (10..ROWS).step_by(97).for_each(|k| read_key(s, "T", k)));
        assert_eq!((missed, absent), (0, 0), "{what}");
        assert!(found > 0, "{what}: {found}");
    };
    read(&db, "replayed");
    db.checkpoint().unwrap();
    drop(db);
    let (again, _) = following(&fs, &log);
    read(&again, "opened again from its checkpoint");
}

/// Verifies: [DESIGN] RULES.md D3719, D157. A partitioned table's UNIQUE
/// constraint without its partition key has a global index, whose entries
/// name rows by their partition's id and their own. Each entry carries its
/// row's leaf in its partition, and each read through the index starts at
/// it, as the partitioned table's TABLE_ACTIVITY row, the sum of its
/// partitions', counts. Regression test (R-TEST-7). Without the fix the
/// entries held no hint, and the partitions' reads used none.
#[test]
fn a_global_indexs_entries_carry_their_partitions_leaves() {
    let db = table();
    let s = db.session("S");
    for sql in [
        "CREATE TABLE P (K INTEGER NOT NULL, G INTEGER NOT NULL, V CHARACTER VARYING(300)) PARTITION BY RANGE (G)",
        "CREATE TABLE P0 PARTITION OF P FOR VALUES FROM (0) TO (1500)",
        "CREATE TABLE P1 PARTITION OF P FOR VALUES FROM (1500) TO (3000)",
        "ALTER TABLE P ADD CONSTRAINT ONE_K UNIQUE (K)",
    ] {
        s.run(sql).unwrap();
    }
    s.commit().unwrap();
    let each: Vec<String> = (0..ROWS).map(|k| format!("({k}, {k}, '{}')", long(k))).collect();
    s.run(&format!("INSERT INTO P VALUES {}", each.join(", "))).unwrap();
    s.commit().unwrap();
    answered_at_hints(&s, ("S", "P"), "global index");
}

/// Verifies: [DESIGN] RULES.md D3719, D3718. A temporary table's rows are
/// its session's instance's, whose engine reads by hints, and its
/// TABLE_ACTIVITY row shows what that engine counted. Each read by the
/// key of rows inserted together is answered at its hint. Regression test
/// (R-TEST-7). Without the fix the instance passed on none of its counts,
/// and the row showed the HINTS_ columns NULL.
#[test]
fn a_temporary_tables_reads_by_hints_are_shown() {
    let db = table();
    let s = db.session("S");
    s.run("CREATE GLOBAL TEMPORARY TABLE TT (K INTEGER NOT NULL UNIQUE, N INTEGER, V CHARACTER VARYING(300)) ON COMMIT PRESERVE ROWS")
        .unwrap();
    s.commit().unwrap();
    s.run(&values("TT", (0, ROWS))).unwrap();
    s.commit().unwrap();
    answered_at_hints(&s, ("S", "TT"), "temporary table");
}
