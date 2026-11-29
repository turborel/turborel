//! Unit tests of a wave's merge with its texts shared: a grouping by
//! texts gives the same groups whichever chunks are kept shared, held in
//! memory or in the spill (RULES.md D1411).

use super::super::How;
use super::super::shared::Sharing;
use super::{HELD, NONE, PASSED, WAVED, differing, set, waved};
use crate::db::{Database, Session};

/// Rows of U.
const ROWS: i64 = 24_000;

/// U, kept by column, of `ROWS` rows: W a text of its own for each of
/// half the rows and one of 300 for the rest, so the morsels hand the
/// partitions both texts mostly new and texts mostly held before; S a
/// text of one of 7 lengths.
fn texts() -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE U (K INTEGER NOT NULL, W VARCHAR(40) NOT NULL, S VARCHAR(12) NOT NULL) USING columnstore",
    )
    .unwrap();
    let a = db.session("A");
    for first in (0..ROWS).step_by(1000) {
        let w = |k: i64| if k.rem_euclid(2) == 0 { format!("a text of its own {k}") } else { format!("one of few {}", k.rem_euclid(300)) };
        let s = |k: i64| "s".repeat(usize::try_from(k.rem_euclid(7)).unwrap_or(0).saturating_add(1));
        let values: Vec<String> = (first..first.saturating_add(1000)).map(|k| format!("({k}, '{}', '{}')", w(k), s(k))).collect();
        a.run(&format!("INSERT INTO U VALUES {}", values.join(", "))).unwrap();
    }
    a.commit().unwrap();
    db.maintain().unwrap();
    set(&db, "EXECUTOR.MORSEL_ROWS", 1000);
    set(&db, "EXECUTOR.WORKERS", 3);
    (db, a)
}

/// Verifies: [DESIGN] (RULES.md D1411) a grouping by texts gives the same
/// groups, in the same order, each set function the same value, MIN of
/// a text and the first row of each group among them, whether a wave's
/// merge keeps shared the chunks its tables take at least half of, every
/// chunk, or none, merged in one pass with every text copied: of a grant
/// that holds the partitions in one wave, of one that merges several
/// waves, a partition's chunks shared in one wave read again in the
/// next, and of one its groups pass, so partitions holding shared chunks
/// are written to the spill and read back.
#[test]
fn a_grouping_by_texts_gives_the_same_groups_whichever_chunks_are_shared() {
    let (db, a) = texts();
    let sql = "SELECT W, COUNT(*), SUM(K), MIN(S), MAX(S) FROM U GROUP BY W";
    for grant in [HELD, WAVED, PASSED] {
        set(&db, "MEMORY.WORK_BYTES", grant);
        let off = waved(&a, sql, &How { forced: NONE, sharing: Sharing::Off, ..How::default() }, 3);
        assert_eq!(off.rows.len(), 12_300, "a grant of {grant}");
        assert!(off.spills > 0 || grant != PASSED, "{} spills of a grant of {grant}", off.spills);
        assert!(off.spills == 0 || grant != HELD, "{} spills of a grant of {grant}", off.spills);
        assert!(off.waves > 0 || grant != WAVED, "{} waves of a grant of {grant}", off.waves);
        for sharing in [Sharing::Bound, Sharing::Every] {
            let made = waved(&a, sql, &How { forced: NONE, sharing, ..How::default() }, 3);
            assert_eq!(differing(&made, &off), None, "{sharing:?}, a grant of {grant}");
            assert_eq!((made.waves, made.spills), (off.waves, off.spills), "{sharing:?}, a grant of {grant}");
        }
    }
}
