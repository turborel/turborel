//! A build in parallel under a small work area, and one canceled.

use super::cases::{Case, cases};
use super::{RECALL_FALL, WORKERS, answers, create, filled, number, recall};
use crate::common::{Counted, exec, rows};
use crate::spilling::Cancelling;
use turborel::db::Database;
use turborel::error::Code;

/// The least MEMORY.WORK_BYTES.
const SMALL: i128 = 64 << 10;
/// The rows of a morsel here, so a part outgrows its share of `SMALL`.
const WIDE_MORSEL: i128 = 1024;
/// The methods whose fill inserts each entry as it is made, on every
/// worker. Their concurrent inserts hold no part, so they spill nothing,
/// and a build of theirs is stopped by its statement's time (RULES.md
/// D1565).
const INSERTED: [&str; 3] = ["diskann", "hnsw", "ivf"];

/// `case`'s database for a build on four threads in a work area of `SMALL`
/// bytes, of parts of `WIDE_MORSEL` rows, its spill areas made by `spill`.
fn small(case: &Case, spill: Box<dyn turborel::spill::Spill>) -> Database {
    let (db, _) = filled(case, WORKERS);
    db.set_spill(spill).unwrap();
    db.set_setting("MEMORY.WORK_BYTES", &number(SMALL)).unwrap();
    db.set_setting("EXECUTOR.MORSEL_ROWS", &number(WIDE_MORSEL)).unwrap();
    db
}

/// What `case`'s index built on four threads, its work area the default,
/// answers, its approximate rows only if it is exact, and its recall.
fn in_memory(case: &Case) -> (Vec<String>, f64) {
    let (db, _) = filled(case, WORKERS);
    let s = db.session("S");
    create(case, &s);
    (answers(case, (&db, &s), case.exact), recall(case, &s))
}

/// Asserts `case`'s index read through `s` answers as its build in memory
/// does. An approximate one built on four threads twice holds two graphs
/// of the same rows, which a search guided by codes trained in its build
/// may walk to other near rows, so its recall is compared, no lower but by
/// `RECALL_FALL`.
fn as_in_memory(case: &Case, (db, s): (&Database, &turborel::db::Session)) {
    let (rows, found) = in_memory(case);
    assert_eq!(answers(case, (db, s), case.exact), rows, "{}", case.method);
    let here = recall(case, s);
    assert!(here >= found - RECALL_FALL, "{}: recall {here}, {found} in memory", case.method);
}

/// Verifies: [DESIGN] RULES.md D1522, D1525, D1565, D38. An index of each
/// built-in method built on four threads in the least work area spills,
/// its runs or its parts written to spill areas, unless its fill inserts
/// each entry as it is made and so holds none, and answers as its build in
/// memory does, an exact one each query's rows, and every one its entries
/// and its recall (`as_in_memory`).
#[test]
fn a_build_in_parallel_spills_within_a_small_work_area() {
    for case in cases() {
        let counted = Counted::default();
        let db = small(&case, Box::new(counted.clone()));
        let s = db.session("S");
        create(&case, &s);
        let holds = !INSERTED.contains(&case.method);
        assert_eq!(counted.taken() > 0, holds, "{}: spilled as it holds entries", case.method);
        as_in_memory(&case, (&db, &s));
    }
}

/// Verifies: [DESIGN] RULES.md D1523, D1565, D44. A build of an index of
/// each built-in method on four threads, canceled as it first reads back
/// what it spilled, or of one whose fill holds nothing as it runs past a
/// statement's least time, stops with SQLCODE -920 and leaves no index
/// behind. The session goes on, and the same statement then builds the
/// index its build in memory builds.
#[test]
fn a_build_in_parallel_is_canceled() {
    for case in cases() {
        let cancelling = Cancelling::default();
        let db = small(&case, Box::new(cancelling.clone()));
        let s = db.session("S");
        let inserted = INSERTED.contains(&case.method);
        if inserted {
            exec(&s, "SET STATEMENT.TIMEOUT_MS = 1").unwrap();
        } else {
            cancelling.arm(&s);
        }
        let first = case.create.first().unwrap();
        assert_eq!(exec(&s, first).err(), Some(Code::Cancelled), "{}: {first}", case.method);
        assert!(inserted || cancelling.fired(), "{}", case.method);
        exec(&s, "ROLLBACK").unwrap();
        exec(&s, "SET STATEMENT.TIMEOUT_MS = 0").unwrap();
        for name in case.indexes {
            let left = rows(&s, &format!("SELECT COUNT(*) FROM INFORMATION_SCHEMA.INDEXES WHERE INDEX_NAME = '{name}'"));
            assert_eq!(left, Ok(vec!["0".to_owned()]), "{}: no {name} left", case.method);
        }
        exec(&s, "COMMIT").unwrap();
        create(&case, &s);
        as_in_memory(&case, (&db, &s));
    }
}
