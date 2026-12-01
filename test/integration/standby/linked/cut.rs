//! A run of a graph's whole structure a crash cut (RULES.md D1584). A
//! primary logs its graph as one run when a member asks for it, or as it
//! opens recovered, after the index's definition. The run begins by
//! emptying a copy and ends with a delta of its own. A crash that synced
//! the run's first records and not the rest leaves a replay part of the
//! graph, so recovery builds the index of its rows and holds every entry.

use turborel::db::{Opened, cut_next_run};
use turborel::log::Lsn;

use super::{METHODS, answers, filled, open};
use crate::common::Scratch;

/// The bytes of the one piece of the run the log keeps, a few records.
const KEPT_BYTES: usize = 4_096;

/// Verifies: [DESIGN] RULES.md D1584, D25. For each graph method, built on
/// one thread and on four, a database crashed after it logged a run of
/// its whole graph a member asked for, only the run's first records logged, recovered
/// by the replay of its log, holds every entry its table's rows give and
/// answers as the database before the crash did.
#[test]
fn recovery_builds_a_graph_whose_whole_run_a_crash_cut() {
    for (method, degree) in METHODS.iter().flat_map(|m| [(*m, 1), (*m, 4)]) {
        let scratch = Scratch::new(&format!("linked-cut-{method}-{degree}"));
        let dir = scratch.path("db");
        let (crashed, _) = open(&dir);
        filled(&crashed, degree);
        let s = crashed.session("S");
        s.run(&format!("CREATE INDEX T_CUT ON T (V) USING {method}")).unwrap();
        s.commit().unwrap();
        cut_next_run("T_CUT", KEPT_BYTES);
        assert!(crashed.whole_wanted("T_CUT", Lsn(0)).unwrap(), "{method} {degree}");
        // The rest of the run, never logged, as the crash came first.
        cut_next_run("", 0);
        let found = answers(&crashed);
        assert_eq!(crashed.index_entries("T_CUT").unwrap(), 1_000, "{method} {degree}");
        let (db, opened) = open(&dir);
        assert!(matches!(opened, Opened::Recovered(_)), "{method} {degree}: {opened:?}");
        assert_eq!(db.index_entries("T_CUT").unwrap(), 1_000, "{method} {degree}");
        assert_eq!(answers(&db), found, "{method} {degree}");
        drop((s, crashed));
    }
}
