//! The measurement behind `LATE_SHARE` (RULES.md D379). A sort of the
//! first rows of LC, a column store table of `ROWS` frozen rows, by a
//! scattered column keeps one in 1.25 to one in 32 of them, and fetches
//! every column. Run once with the columns the key does not read read
//! late at every share and once with them read whole, the share below
//! which the late read is faster is the one `LATE_SHARE` names.

use super::fetched;
use super::harness::{Bench, Case};
use turborel::db::Database;
use turborel::threads::JobPolicy;

/// Rows of LC.
const ROWS: u64 = 200_000;
/// Rows inserted by one statement as LC is filled.
const BATCH: u64 = 1_000;
/// The input's rows over the rows kept, in hundredths.
const RATIOS: [u64; 10] = [125, 150, 200, 300, 400, 600, 800, 1_200, 1_600, 3_200];

/// Measures each share's sort.
pub fn sweep(bench: &Bench) {
    let db = database();
    let s = db.session("L");
    // On one thread, as a parallel sort reads columns late only of a
    // few first rows (`exec/parallel/sorted.rs`).
    s.run("SET EXECUTOR.DEGREE = 1").unwrap();
    for ratio in RATIOS {
        let kept = ROWS * 100 / ratio;
        let sql = format!("SELECT * FROM LC ORDER BY C FETCH FIRST {kept} ROWS ONLY");
        bench.measure(Case::new(format!("first rows sorted, one in {}.{:02} kept", ratio / 100, ratio % 100), "rows"), || {
            fetched(&s, &sql);
            ROWS
        });
    }
}

/// Schema L with LC of `ROWS` rows in the column store, frozen, C a
/// scattered key and the other columns numbers and texts of each row.
fn database() -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION L CREATE TABLE LC (K INTEGER, C INTEGER, A INTEGER, D DECIMAL(9,2), T VARCHAR(20), \
         U VARCHAR(60)) USING columnstore",
    )
    .unwrap();
    let s = db.session("L");
    for first in (0..ROWS).step_by(BATCH as usize) {
        let rows: Vec<String> = (first..first + BATCH)
            .map(|k| {
                let c = (k * 7_919) % ROWS;
                format!(
                    "({k}, {c}, {}, {}.{:02}, 'name {}', 'customer{k}@mail{}.example.com')",
                    c % 1_000,
                    c % 977,
                    c % 100,
                    c % 300,
                    k % 7
                )
            })
            .collect();
        s.run(&format!("INSERT INTO LC VALUES {}", rows.join(", "))).unwrap();
    }
    s.commit().unwrap();
    db.maintain().unwrap();
    db.analyze("L.LC").unwrap();
    db
}
