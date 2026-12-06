//! An index of each built-in method built between a checkpoint and the
//! next, which a crash cuts (RULES.md D1584, D4040).

use std::sync::Arc;

use turborel::db::Database;
use turborel::log::MemoryLog;
use turborel::params::Params;

use super::{HALTS, crashed_across, followed, primary, recovered};
use crate::common::rows;
use crate::parallel::builds::cases::{Case, cases};

/// The rows of each table before the first checkpoint, between the two,
/// and after the second.
const STEPS: [std::ops::Range<u64>; 3] = [0..1000, 1000..2000, 2000..3000];

/// Rows `keys` of `case`'s table, inserted and committed through `db`.
fn inserted(case: &Case, db: &Database, keys: std::ops::Range<u64>) {
    let s = db.session("S");
    case.insert(&s, keys);
    s.commit().unwrap();
}

/// What `db` holds of `case`'s indexes: each query's plan showing the
/// index and, of an index answering exactly, its rows; each index's
/// structure sound and its entries, or, of one answering approximately,
/// how many.
fn held(case: &Case, db: &Database) -> Vec<String> {
    let s = db.session("S");
    let mut out = Vec::new();
    for (sql, shown) in &case.queries {
        let plan = s.explain(sql, &Params::new()).unwrap_or_else(|e| panic!("{}: {sql}: {e}", case.method));
        assert!(plan.contains(shown.as_str()), "{}: {sql} shows no {shown}: {plan}", case.method);
        let found = rows(&s, sql).unwrap_or_else(|e| panic!("{}: {sql}: {e:?}", case.method));
        assert!(!found.is_empty(), "{}: {sql} finds rows", case.method);
        if case.exact {
            out.push(format!("{sql}: {found:?}"));
        }
    }
    s.commit().unwrap();
    for name in case.indexes {
        let contents = db.index_contents(name).unwrap_or_else(|e| panic!("{}: {name}: {e}", case.method));
        assert_eq!(contents.broken, Vec::<String>::new(), "{}: {name} is sound", case.method);
        if case.method == "btree" {
            // Its value is the leaf the table wrote the row in, a hint each
            // member makes of its own pages (RULES.md D500), so its keys alone.
            out.extend(contents.entries.iter().map(|e| format!("{name} {}", e.split(' ').next().unwrap_or_default())));
        } else if case.exact {
            out.extend(contents.entries.into_iter().map(|e| format!("{name} {e}")));
        } else {
            out.push(format!("{name}: {} entries", contents.entries.len()));
        }
    }
    let counted = format!("SELECT COUNT(*) FROM {}", case.table);
    out.push(format!("{counted}: {:?}", rows(&db.session("S"), &counted)));
    out
}

/// Asserts `got` is `want`, telling the lines either lacks.
fn same(got: &[String], want: &[String], what: &str) {
    let lacking: Vec<&String> = want.iter().filter(|w| !got.contains(w)).collect();
    let extra: Vec<&String> = got.iter().filter(|g| !want.contains(g)).collect();
    let (l, e) = (lacking.len(), extra.len());
    let (lacking, extra) = (&lacking[..l.min(6)], &extra[..e.min(6)]);
    assert!(got == want, "{what}: {l} lacking {lacking:?}, {e} extra {extra:?}, {} lines of {}", got.len(), want.len());
}

/// Verifies: [DESIGN] RULES.md D1584, D4040. The index of each built-in
/// method built between a checkpoint and the next, which a crash cuts at
/// each point it may, of a table written before, between and after, is
/// followed and recovered as the primary holds it, sound, read by the
/// queries it answers, and of a method answering exactly holding the
/// primary's entries and answers.
#[test]
fn an_index_of_each_method_built_in_a_checkpoint_a_crash_cuts_is_followed_whole() {
    let mut failed = Vec::new();
    for case in cases() {
        for halt in HALTS {
            let log = Arc::new(MemoryLog::new());
            let (primary, halting) = primary(&log);
            (case.define)(&primary);
            inserted(&case, &primary, STEPS[0].clone());
            let crashed = crashed_across(&primary, &halting, halt, || {
                let s = primary.session("S");
                for sql in &case.create {
                    s.run(sql).unwrap_or_else(|e| panic!("{}: {sql}: {e}", case.method));
                    s.commit().unwrap();
                }
                inserted(&case, &primary, STEPS[1].clone());
            });
            inserted(&case, &primary, STEPS[2].clone());
            let want = held(&case, &primary);
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                same(&held(&case, &followed(&crashed, &log)), &want, &format!("{} {halt:?}: followed", case.method));
                same(&held(&case, &recovered(&crashed, &log)), &want, &format!("{} {halt:?}: recovered", case.method));
            }));
            if checked.is_err() {
                failed.push(format!("{} {halt:?}", case.method));
            }
        }
    }
    assert!(failed.is_empty(), "methods not followed whole: {failed:?}");
}
