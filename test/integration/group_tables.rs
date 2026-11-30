//! \[DESIGN\] A column store's texts coded by their group's table of
//! symbols (RULES.md D1342) are read after everything a group passes
//! through. A group is frozen of a table's rows or loaded straight to
//! groups. It is backed up and restored, and recovered after a failure of
//! the system, with a checkpoint before it or none. After each, a LIKE and comparisons the
//! scan judges of the codes where they lie give the rows a row store
//! gives of the same texts.

use std::path::Path;
use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::backup::BackupOptions;
use turborel::db::{Database, OpenOptions, Session};
use turborel::disk::io::FileSystem;
use turborel::params::Load;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::backups::{dir_target, open, options, restored};
use crate::bulk_durable::crashed_segments;
use crate::common::{Scratch, rows};
use crate::faults::{Faults, FaultyFs};
use crate::log_sync::last_segment;

/// The rows of each table, two groups of 2,048.
const ROWS: i64 = 4096;

/// What is asked of each table, `{T}` its name. The queries are a LIKE of
/// a piece between, a NOT LIKE of a first piece, a comparison, and an
/// equality or a LIKE with its rows.
const ASKED: [&str; 4] = [
    "SELECT COUNT(*) FROM {T} WHERE U LIKE '%item-13%'",
    "SELECT COUNT(*) FROM {T} WHERE U NOT LIKE 'https://www.example1%'",
    "SELECT COUNT(*) FROM {T} WHERE U > 'https://www.example38'",
    "SELECT K, U FROM {T} WHERE U = 'https://www.example7.org/catalog/item-87.html' OR U LIKE '%item-40_.html' ORDER BY K",
];

/// Row `k`'s web address, every eleventh null.
fn address(k: i64) -> Option<String> {
    (k % 11 != 3).then(|| format!("https://www.example{}.org/catalog/item-{k}.html", k % 40))
}

/// Makes schema C. G is of the column store, frozen of its rows. L is of
/// the column store, loaded straight to groups. R is of the row store.
/// Each holds a key and a web address.
fn schema(db: &Database) {
    db.schema(
        "CREATE SCHEMA AUTHORIZATION C \
           CREATE TABLE G (K INTEGER NOT NULL, U VARCHAR(200)) USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 2048) \
           CREATE TABLE L (K INTEGER NOT NULL, U VARCHAR(200)) USING columnstore \
             WITH (COLUMNSTORE.GROUP_ROWS = 2048, COLUMNSTORE.LOAD = 'GROUPS') \
           CREATE TABLE R (K INTEGER NOT NULL, U VARCHAR(200))",
    )
    .unwrap();
}

/// Fills G and R by INSERT and L by a load, `ROWS` rows each, commits,
/// and freezes G's rows.
fn filled(db: &Database) {
    let c = db.session("C");
    for first in (0..ROWS).step_by(1024) {
        let text = |k: i64| address(k).map_or_else(|| "NULL".to_owned(), |u| format!("'{u}'"));
        let values: Vec<String> = (first..first + 1024).map(|k| format!("({k}, {})", text(k))).collect();
        for table in ["G", "R"] {
            c.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).unwrap();
        }
    }
    let load = c.prepare("INSERT INTO L (K, U) VALUES (?, ?)").unwrap();
    let given = |k: i64| vec![Value::Exact(Decimal::new(i128::from(k), 0)), address(k).map_or(Value::Null, |u| Value::Char(u.into()))];
    for first in (0..ROWS).step_by(2048) {
        c.execute_prepared_rows(&load, &(first..first + 2048).map(given).collect::<Vec<_>>(), Load::Going).unwrap();
    }
    c.execute_prepared_rows(&load, &[], Load::Ending).unwrap();
    c.commit().unwrap();
    drop(c);
    db.maintain().unwrap();
}

/// What `ASKED` gives of `table`.
fn answers(s: &Session, table: &str) -> Vec<Vec<String>> {
    ASKED.iter().map(|sql| rows(s, &sql.replace("{T}", table)).unwrap()).collect()
}

/// Asserts that each of the tables `coded` holds its addresses coded by
/// symbols, every row of them, and that G and L answer `ASKED` as R
/// does, each answer of some rows.
fn coded_and_right(db: &Database, coded: &[&str], when: &str) {
    let c = db.session("C");
    let by_symbols = "SELECT TABLE_NAME, SUM(ROW_COUNT) FROM INFORMATION_SCHEMA.COLUMN_STORAGE \
                      WHERE COLUMN_NAME = 'U' AND ENCODING = 'FSST' AND BYTES > 0 GROUP BY TABLE_NAME ORDER BY TABLE_NAME";
    let wanted: Vec<String> = coded.iter().map(|table| format!("{table},4096")).collect();
    assert_eq!(rows(&c, by_symbols).unwrap(), wanted, "{when}: coded by symbols");
    let wanted = answers(&c, "R");
    assert!(wanted.iter().all(|rows| !rows.is_empty() && rows[0] != "0"), "{when}: {wanted:?}");
    assert_eq!(wanted[3].len(), 11, "{when}: one address and ten of a piece");
    for table in ["G", "L"] {
        assert_eq!(answers(&c, table), wanted, "{when}: {table}");
    }
}

/// Verifies: [X3.135-1986 §5.14 GR5, §5.11 GR5]; [DESIGN]
/// RULES.md D1342. A table's rows frozen, and rows loaded straight to
/// groups, hold their texts coded by their group's table of symbols, and
/// a LIKE, a NOT LIKE and comparisons of them give the rows a row store
/// gives.
#[test]
fn frozen_and_loaded_texts_coded_by_a_groups_table_answer_as_a_row_store() {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    schema(&db);
    filled(&db);
    coded_and_right(&db, &["G", "L"], "frozen and loaded");
}

/// Verifies: [EXTENSION] RULES.md D160, D162; [DESIGN] RULES.md D1342. A
/// backup of a database whose groups hold tables of symbols restores them
/// with their groups, and the restored database judges a LIKE and
/// comparisons of the codes as the one backed up does.
#[test]
fn a_backup_restores_groups_with_their_tables_of_symbols() {
    let scratch = Scratch::new("group-tables-backup");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = open(&scratch.path("db"), &clock);
    db.set_job_policy(JobPolicy::Manual).unwrap();
    schema(&db);
    filled(&db);
    coded_and_right(&db, &["G", "L"], "before the backup");
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    let back = restored(&options(&scratch.path("restored"), &location), &clock);
    coded_and_right(&back, &["G", "L"], "restored");
}

/// The database in `dir` of `fs`, opened, its background work done only
/// when asked.
fn opened(fs: &Arc<dyn FileSystem>, dir: &Path) -> Database {
    let db = Database::new();
    db.open_files(fs, dir, &OpenOptions::default()).unwrap();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db
}

/// Verifies: [DESIGN] RULES.md D25, D1146, D1342. Groups that hold
/// tables of symbols, frozen and loaded, are recovered after a failure
/// of the system that follows a checkpoint, and after a clean close. The
/// database opened again holds them coded by symbols, and judges a LIKE
/// and comparisons of the codes as the first did. A failure with no
/// checkpoint cuts the log and the groups' segments to their last sync.
/// Then the loaded groups are recovered coded, and the rows frozen since
/// the last checkpoint are in their tree again, read as they were. Frozen
/// again, they hold a table of symbols once more.
#[test]
fn groups_with_tables_of_symbols_are_recovered() {
    for (checkpoint, crash) in [(false, true), (true, true), (false, false)] {
        let scratch = Scratch::new("group-tables-recovery");
        let dir = scratch.path("db");
        let (fs, faults): (Arc<dyn FileSystem>, Arc<Faults>) = FaultyFs::with_faults();
        let db = opened(&fs, &dir);
        schema(&db);
        filled(&db);
        // A commit after the freeze, so the log is synced past it.
        let c = db.session("C");
        c.run("INSERT INTO R VALUES (-1, NULL)").unwrap();
        c.commit().unwrap();
        drop(c);
        let when = format!("checkpoint {checkpoint}, crash {crash}");
        coded_and_right(&db, &["G", "L"], &when);
        if checkpoint {
            db.checkpoint().unwrap();
        }
        if !crash {
            db.close().unwrap();
        }
        drop(db);
        if crash {
            faults.cut_to_synced(&last_segment(&dir));
            crashed_segments(&faults, &dir, false);
        }
        let again = opened(&fs, &dir);
        let kept: &[&str] = if crash && !checkpoint { &["L"] } else { &["G", "L"] };
        coded_and_right(&again, kept, &format!("opened again after {when}"));
        again.maintain().unwrap();
        coded_and_right(&again, &["G", "L"], &format!("frozen again after {when}"));
    }
}
