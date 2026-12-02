//! A graph's definition replayed before the run of its whole (RULES.md
//! D1584). The primary logs a graph index's definition, then a run of its
//! whole graph that empties a copy first. A member following replays the
//! definition without building the graph of its rows. Until the run ends
//! it holds a run begun, every search of the index declines, and it takes
//! no checkpoint. Once the run ends it holds the primary's graph.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::error::Code;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;

use super::{LINKED, METHODS, answers, filled, kind, vector};
use crate::common::{Scratch, after_crash, rows};

/// The position of the first record of an index's structure `log` holds.
pub(super) fn first_linked(log: &MemoryLog) -> Lsn {
    log.read_from(Lsn(0)).map(Result::unwrap).find(|(_, bytes)| kind(bytes) == LINKED).map(|(at, _)| at).unwrap()
}

/// The nearest ten rows to one vector through `db`, approximate or exact.
pub(super) fn nearest(db: &Database, approx: &str) -> Result<Vec<String>, Code> {
    let s = db.session("S");
    let sql = format!("SELECT N FROM T ORDER BY VECTOR_DISTANCE(V, {}, 'EUCLIDEAN') FETCH {approx} FIRST 10 ROWS ONLY", vector(4_242));
    let found = rows(&s, &sql);
    s.run("ROLLBACK").unwrap();
    found
}

/// Verifies: [DESIGN] RULES.md D1584, D57. For each graph method, a
/// database following given the primary's records through the index's
/// definition, and not the run of its whole graph after it, builds no
/// graph of its rows: the index holds no entry. A nearest search through
/// it declines, so it reads the table and gives the exact rows, and with
/// VECTOR.APPROX_FALLBACK OFF it is refused. Its checkpoint waits for the
/// run. Given the run, it holds every entry, answers as the primary does,
/// searches its graph with no fallback, and the run no longer holds its
/// checkpoint back.
#[test]
fn a_follower_given_a_graphs_definition_alone_builds_and_reads_none_of_it() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("linked-begun-{method}"));
        let log = Arc::new(MemoryLog::new());
        let primary = Database::new();
        primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
        filled(&primary, 1);
        let s = primary.session("S");
        s.run(&format!("CREATE INDEX T_V ON T (V) USING {method}")).unwrap();
        s.commit().unwrap();
        let run = first_linked(&log);
        let follower = Database::new();
        follower.set_job_policy(JobPolicy::Manual).unwrap();
        follower.open_following(&after_crash(), &scratch.path("follower"), &OpenOptions::default()).unwrap();
        let before = log.read_from(Lsn(0)).take_while(|read| read.as_ref().is_ok_and(|(at, _)| *at < run));
        Standby::replay(&follower, &mut before.collect::<Vec<_>>().into_iter()).unwrap();
        assert_eq!(follower.index_entries("T_V").unwrap(), 0, "{method}: no graph of its rows");
        assert_eq!(nearest(&follower, "APPROX"), nearest(&follower, ""), "{method}: the table read");
        let refused = follower.session("S");
        refused.run("SET VECTOR.APPROX_FALLBACK = 'OFF'").unwrap();
        let sql = format!("SELECT N FROM T ORDER BY VECTOR_DISTANCE(V, {}, 'EUCLIDEAN') FETCH APPROX FIRST 10 ROWS ONLY", vector(7));
        assert_eq!(rows(&refused, &sql), Err(Code::Unsupported), "{method}: declined");
        refused.run("ROLLBACK").unwrap();
        let held = follower.checkpoint().unwrap_err();
        assert!(held.code == Code::Conflict && held.msg.contains("D1584"), "{method}: {held:?}");
        Standby::replay(&follower, &mut log.read_from(run)).unwrap();
        assert_eq!(follower.index_entries("T_V").unwrap(), 1_000, "{method}");
        assert_eq!(follower.linked_stamp("T_V").unwrap(), primary.linked_stamp("T_V").unwrap(), "{method}");
        assert_eq!(answers(&follower), answers(&primary), "{method}");
        assert_eq!(rows(&refused, &sql).map(|found| found.len()), Ok(10), "{method}: searched once the run ended");
        refused.run("ROLLBACK").unwrap();
        if let Err(e) = follower.checkpoint() {
            assert!(!e.msg.contains("D1584"), "{method}: {e:?}");
        }
    }
}
