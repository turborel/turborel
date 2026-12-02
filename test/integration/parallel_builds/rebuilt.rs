//! Recovery's mending against a rebuild (RULES.md D1497, D2750). Each
//! built-in method's index, reopened as its checkpoint left it after a
//! crash in the middle of a transaction's writes, is mended to hold what
//! the same index built anew over the recovered table holds, entry by
//! entry.

use std::path::Path;

use super::cases::{Case, ROWS, cases};
use super::{alike, create, held, number, readied};
use crate::common::{Scratch, after_crash, exec};
use turborel::db::{Database, OpenOptions, Opened};

/// The database of files in `dir`, mending on one thread.
fn on_files(dir: &Path) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &number(1)).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    readied(&db, 1);
    (db, opened)
}

/// `case`'s table of half its rows in a database of files in `dir`, its
/// index made and checkpointed. Then the other half is inserted, rows are
/// updated and deleted and that is committed, and a second transaction
/// inserts, updates and deletes more and is left open as another
/// commits and the database crashes. The database opened again, mended.
fn crashed_mid_write(case: &Case, dir: &Path) -> Database {
    let half = ROWS >> 1_u32;
    let (crashed, _) = on_files(dir);
    (case.define)(&crashed);
    let s = crashed.session("S");
    case.insert(&s, 0..half);
    s.commit().unwrap();
    create(case, &s);
    crashed.checkpoint().unwrap();
    case.insert(&s, half..ROWS - 200);
    exec(&s, &format!("UPDATE {} SET N = N + {ROWS} WHERE N < 100", case.table)).unwrap();
    exec(&s, &format!("DELETE FROM {} WHERE N >= {half} AND N < {}", case.table, half + 100)).unwrap();
    s.commit().unwrap();
    case.insert(&s, ROWS - 200..ROWS);
    exec(&s, &format!("UPDATE {} SET N = N + {ROWS} WHERE N >= 100 AND N < 200", case.table)).unwrap();
    exec(&s, &format!("DELETE FROM {} WHERE N >= 200 AND N < 300", case.table)).unwrap();
    // A commit of another session syncs the log through the open
    // transaction's changes, so recovery reads them and undoes them.
    let other = crashed.session("S");
    case.insert(&other, 3 * ROWS..3 * ROWS + 1);
    other.commit().unwrap();
    drop((s, other, crashed));
    let (db, opened) = on_files(dir);
    assert!(matches!(opened, Opened::Recovered(report) if report.redone > 0 && report.undone > 0), "{}: {opened:?}", case.method);
    db
}

/// Verifies: [DESIGN] RULES.md D1497, D2750. Each built-in method's index,
/// reopened as its checkpoint left it after a crash in the middle of a
/// transaction that inserted, updated and deleted rows, after a committed
/// one that did the same, is mended to hold what the index dropped and
/// built anew over the recovered table holds, record by record or row and
/// vector by row and vector, each structure sound. So mending keeps every
/// entry it should and none of a change undone.
#[test]
fn recovery_mends_each_index_to_what_a_rebuild_holds() {
    for case in cases() {
        let scratch = Scratch::new(&format!("parallel-builds-rebuilt-{}", case.method.replace(' ', "-")));
        let db = crashed_mid_write(&case, &scratch.path("db"));
        let mended = held(&case, &db);
        let s = db.session("S");
        for name in case.indexes.iter().rev() {
            exec(&s, &format!("DROP INDEX {name}")).unwrap_or_else(|e| panic!("{}: drop {name}: {e:?}", case.method));
            s.commit().unwrap();
        }
        create(&case, &s);
        alike(&case, &held(&case, &db), &mended);
    }
}
