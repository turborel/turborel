//! Unit tests of a wave's merge with its texts shared: a grouping by
//! texts gives the same groups whichever chunks are kept shared, held in
//! memory or in the spill (RULES.md D1411).

use super::super::How;
use super::super::shared::Sharing;
use super::{HELD, NONE, PASSED, differing, set, waved};
use crate::db::{Database, Session};

/// Rows of U.
const ROWS: i64 = 24_000;

/// A grant under which the grouping of U merges several waves and holds
/// its partitions in memory.
const WAVES: i128 = 1_048_576;

/// A grant under which the grouping of U merges several waves, then
/// writes its partitions to the spill.
const SPILLED: i128 = 524_288;

/// U, kept by column, of `ROWS` rows: W a long text of its own for a
/// row in five and one of 120 short ones for the rest, so a morsel's
/// chunks hold some texts new to the partitions and many held before,
/// and the chunks of the waves after the first are mostly copied out;
/// S a text of one of 7 lengths.
fn texts() -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE U (K INTEGER NOT NULL, W VARCHAR(80) NOT NULL, S VARCHAR(12) NOT NULL) USING columnstore",
    )
    .unwrap();
    let a = db.session("A");
    for first in (0..ROWS).step_by(1000) {
        let w = |k: i64| {
            if k.rem_euclid(5) == 0 {
                format!("a text of its own, of a row in five, {k:0>40}")
            } else {
                format!("one of few {}", k.rem_euclid(150))
            }
        };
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

/// Verifies: [DESIGN] (RULES.md D1411) A grouping by texts gives the same
/// groups, in the same order, each set function the same value, MIN of a text
/// and the first row of each group among them, whether a wave's merge keeps
/// shared the chunks its tables take at least half of, every chunk, or none,
/// merged in one pass with every text copied: of a grant that holds the
/// partitions in one wave, of one that merges several waves, a partition's
/// chunks shared in one wave read again in the next, and of two its groups pass,
/// so partitions holding chunks shared over several waves are written to the
/// spill and read back. Each merges waves under all but the first, and spills
/// under the last two.
#[test]
fn a_grouping_by_texts_gives_the_same_groups_whichever_chunks_are_shared() {
    let (db, a) = texts();
    let sql = "SELECT W, COUNT(*), SUM(K), MIN(S), MAX(S) FROM U GROUP BY W";
    for grant in [HELD, WAVES, SPILLED, PASSED] {
        set(&db, "MEMORY.WORK_BYTES", grant);
        let off = waved(&a, sql, &How { forced: NONE, sharing: Sharing::Off, ..How::default() }, 3);
        assert_eq!(off.rows.len(), 4920, "a grant of {grant}");
        for sharing in [Sharing::Off, Sharing::Bound, Sharing::Every] {
            let made = waved(&a, sql, &How { forced: NONE, sharing, ..How::default() }, 3);
            assert_eq!(differing(&made, &off), None, "{sharing:?}, a grant of {grant}");
            assert!(made.waves > 0 || grant == HELD, "{sharing:?}: {} waves of a grant of {grant}", made.waves);
            assert!(made.spills > 0 || grant > SPILLED, "{sharing:?}: {} spills of a grant of {grant}", made.spills);
            assert!(made.spills == 0 || grant != HELD, "{sharing:?}: {} spills of a grant of {grant}", made.spills);
        }
    }
}
