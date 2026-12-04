//! An inverted index's nearest reads spread, their searches cut by row
//! (RULES.md D1579, D1581), as every method's are compared (`indexes.rs`).

use turborel::db::Database;
use turborel::error::{Code, SqlError};
use turborel_test_support::database::{rows, sparse_vector};

use super::super::group::Group;
use super::{Case, compared, made};
use crate::replication::eventually;

/// The rows of the table.
const ROWS: u32 = 3_000;

/// The case of a table of `ROWS` rows of sparse vectors and their inverted
/// index, its group named `name`, asking `queries`.
fn case<'a>(name: &'a str, queries: &'a [&'a str]) -> Case<'a> {
    let filled = (0..ROWS)
        .step_by(250)
        .map(|first| {
            let values: Vec<String> = (first..first + 250)
                .map(|k| format!("({k}, {}, {})", sparse_vector(&[(k % 37, 1.0 + f64::from(k % 101) / 10.0), (k % 11 + 50, 0.5)]), k % 3))
                .collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain(["CREATE VECTOR INDEX TSV ON T (SV) ORGANIZATION INVERTED".to_owned()])
        .collect();
    Case {
        name,
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, SV VECTOR(100, 257), C INTEGER)",
        filled,
        counted: "SELECT COUNT(*), SUM(C) FROM T",
        queries,
        cut: "cut by rows of TSV",
    }
}

/// Verifies: [EXTENSION] RULES.md D1508, D1579, D1581. FETCH APPROX of a
/// DOT distance through an inverted index, alone and with a condition on
/// another column, gives the same rows read on one node and spread over
/// two members, on the primary and on a backup, and EXPLAIN shows its
/// search cut by row.
#[test]
fn an_inverted_index_spreads_its_nearest_reads_cut_by_row() {
    let near = sparse_vector(&[(7, 1.0), (55, 0.25)]);
    let first = format!("SELECT K FROM T ORDER BY VECTOR_DISTANCE(SV, {near}, 'DOT') FETCH APPROX FIRST 5 ROWS ONLY");
    let kept = format!("SELECT K, C FROM T WHERE C = 1 ORDER BY VECTOR_DISTANCE(SV, {near}, 'DOT') FETCH APPROX FIRST 7 ROWS ONLY");
    compared(&case("spread-sparse", &[&first, &kept]));
}

/// Verifies: [EXTENSION] RULES.md D1508, D1579. A setup a view change cuts
/// short, after its schema, after its rows or after its index, each held by
/// every member, is made again whole on the member serving next, as
/// `Group::on_primary` makes it, and every member then holds its rows.
#[test]
fn an_inverted_index_setup_a_view_change_cuts_short_is_made_again() {
    for (step, name) in ["spread-sparse-cut-schema", "spread-sparse-cut-rows", "spread-sparse-cut-index"].into_iter().enumerate() {
        let case = case(name, &[]);
        let mut group = Group::new(name, 3);
        let (filled, index) = case.filled.split_at(case.filled.len() - 1);
        // The try a view change cuts short, itself tried again whole if an
        // early view change cuts it short first.
        group.on_primary(|db: &Database| -> Result<(), SqlError> {
            if db.owner()?.is_none() {
                db.create_user("OWNER", b"x")?;
            }
            Group::begun(db).map_err(|code| SqlError::new(code, "dropping schema Y".to_owned()))?;
            db.schema(case.tables)?;
            let s = db.session("Y");
            for sql in filled.iter().take(if step > 0 { filled.len() } else { 0 }) {
                s.run(sql)?;
            }
            s.commit()?;
            if step > 1 {
                s.run(&index[0])?;
            }
            Ok(())
        });
        let mut expected = Err(Code::Connection);
        assert!(eventually(|| {
            expected = rows(&group.nodes[group.primary()].db.session("Y"), case.counted);
            expected.is_ok()
        }));
        let held = |node: &Database| rows(&node.session("Y"), case.counted) == expected && (step < 2 || node.index_stamp("TSV").is_ok());
        assert!(group.nodes.iter().all(|n| eventually(|| held(&n.db))), "{name}: every member holds what the try made");
        let at = group.primary();
        group.stop(at);
        assert!(eventually(|| group.nodes.iter().enumerate().any(|(me, n)| me != at && n.serves())), "{name}: another member serves");
        group.restart(at);
        made(&group, &case);
        group.stop_all();
    }
}

/// Verifies: [EXTENSION] RULES.md D1508, D1579, D2791. A setup whose
/// primary is cut off from the others partway, at each of a sweep of
/// moments, is made whole on the member serving next, and every member
/// then holds its rows. Regression test (R-TEST-7). Cut off after the
/// first user's record and before its owner's, the next primary held a
/// user and no owner, so the setup made the user again and was refused.
#[test]
fn an_inverted_index_setup_cut_off_partway_is_made_again() {
    for delay in (0..1_600_u64).step_by(100) {
        let name = format!("spread-sparse-sweep-{delay}");
        let case = case(&name, &[]);
        let group = Group::new(&name, 3);
        let at = group.primary();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(delay));
                group.cut(at, true);
                std::thread::sleep(std::time::Duration::from_millis(3_000));
                group.cut(at, false);
            });
            made(&group, &case);
        });
        group.stop_all();
    }
}
