//! The progress of an index's build, of every built-in method, on one
//! thread and on several.

use turborel::exec::progress::INDEX_BUILD;

use super::{done, recorded, rising};
use crate::parallel::builds::cases::{ROWS, cases};
use crate::parallel::builds::filled;

/// Verifies: [EXTENSION] RULES.md D2643. The build of an index of each
/// built-in method counts the rows it reads, on one thread and on four,
/// the counts of all its threads summed. Its count never falls and never
/// passes the rows estimated, its table's, and reaches them as it ends.
/// It names no plan, and leaves no progress once ended.
#[test]
fn an_index_build_of_each_method_counts_its_rows() {
    for case in cases() {
        for degree in [1, 4] {
            let (db, _) = filled(&case, degree);
            let s = db.session("S");
            let seen: Vec<_> = case.create.iter().flat_map(|sql| recorded(&db, &s, sql)).collect();
            let built = done(&seen, INDEX_BUILD);
            let what = format!("{} on {degree}: {built:?}", case.method);
            assert!(!built.is_empty(), "{what}");
            assert!(built.iter().all(|&(rows, est)| est.is_some_and(|est| rows <= est)), "{what}");
            assert!(built.iter().any(|&(rows, est)| est == Some(rows) && rows >= ROWS), "{what}");
            assert!(seen.iter().flatten().filter(|p| p.kind == INDEX_BUILD).all(|p| p.plan.is_none()), "{what}");
            if case.indexes.len() == 1 {
                assert!(rising(&built), "{what}");
            }
        }
    }
}
