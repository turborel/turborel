//! Writers beside a build in parallel.

use std::thread;

use super::cases::{Case, ROWS, cases};
use super::{WORKERS, answers, create, filled};
use crate::common::settle;
use turborel::db::{Database, Session};

/// The tries a writer makes of a change a build refuses.
const TRIES: usize = 1000;

/// The changes the writers make of `case`'s table, each a transaction:
/// rows inserted past the first, some deleted, and some updated in place.
fn changes(case: &Case) -> Vec<String> {
    let t = case.table;
    let mut out: Vec<String> = (ROWS..ROWS + 600)
        .step_by(50)
        .map(|start| {
            let values: Vec<String> = (start..start + 50).map(case.row).collect();
            format!("INSERT INTO {t} VALUES {}", values.join(", "))
        })
        .collect();
    out.extend((100..300).step_by(50).map(|from| format!("DELETE FROM {t} WHERE N >= {from} AND N < {}", from + 50)));
    out.extend((1000..1200).step_by(50).map(|from| format!("UPDATE {t} SET N = N WHERE N >= {from} AND N < {}", from + 50)));
    out
}

/// Runs `sql` through `s` and commits it, again while a build refuses it.
fn committed(s: &Session, sql: &str) {
    for _ in 0..TRIES {
        if s.run(sql).and_then(|_| s.commit()).is_ok() {
            return;
        }
        s.run("ROLLBACK").unwrap();
    }
    panic!("{sql} never commits");
}

/// `case`'s database built on four threads while two writers make its
/// changes, each half of them, the old versions then collected.
fn built_beside(case: &Case) -> Database {
    let (db, _) = filled(case, WORKERS);
    let changes = changes(case);
    let (even, odd): (Vec<_>, Vec<_>) = changes.iter().enumerate().partition(|(n, _)| n % 2 == 0);
    thread::scope(|scope| {
        for half in [even, odd] {
            let db = &db;
            scope.spawn(move || {
                let s = db.session("S");
                for (_, sql) in half {
                    committed(&s, sql);
                }
            });
        }
        create(case, &db.session("S"));
    });
    settle(&db);
    db
}

/// Verifies: [DESIGN] RULES.md D1520, D1521, D1528, D41. An index of each
/// built-in method built on four threads while writers insert, delete and
/// update its table loses no entry. Once the old versions are collected it
/// holds as many entries as the index built on one thread after the same
/// changes, and an index answering exactly gives the same rows.
#[test]
fn writers_beside_a_build_in_parallel_lose_no_entry() {
    for case in cases() {
        let db = built_beside(&case);
        let (after, _) = filled(&case, 1);
        let s = after.session("S");
        for sql in changes(&case) {
            committed(&s, &sql);
        }
        create(&case, &s);
        settle(&after);
        let beside = answers(&case, (&db, &db.session("S")), case.exact);
        assert_eq!(beside, answers(&case, (&after, &s), case.exact), "{}", case.method);
    }
}
