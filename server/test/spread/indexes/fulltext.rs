//! The full-text index's parts spread, cut by row (RULES.md D1577,
//! D1578), as every method's are compared (`indexes.rs`). Rank's read
//! spreads with the statistics its statement read, so a member whose own
//! differ ranks as the asking node does.

use turborel::db::Database;

use super::super::group::Group;
use super::{Case, analyzed, compared, made, ordered, reader, spread};
use crate::replication::eventually;

/// The rows of the table.
const ROWS: usize = 20_000;

/// The words a text is made of.
const WORDS: [&str; 6] = ["amber", "birch", "cedar", "delta", "ember", "fjord"];

/// Rank's read of the best rows, through the index.
const RANKED: &str = r#"SELECT K, RANK(B, '"grove7" | "cedar"') AS R FROM F ORDER BY R DESC NULLS LAST FETCH FIRST 5 ROWS ONLY"#;

/// The best rows of a condition by Rank, with a call of Rank of another
/// pattern beside it, which a part of the table's scan computes.
const RANKED_KEPT: &str = r#"SELECT K, G, RANK(B, '"amber"') AS A, RANK(B, '"grove3" & "birch"') AS R FROM F WHERE G = 4 ORDER BY R DESC NULLS LAST FETCH FIRST 7 ROWS ONLY"#;

/// The statement inserting the rows of keys from `first` up to `last`.
fn inserted(first: usize, last: usize) -> String {
    let values: Vec<String> = (first..last)
        .map(|k| {
            let words: Vec<&str> = (0..3).map(|i| WORDS[(k * 5 + i * 7) % 6]).collect();
            format!("({k}, {}, 'row{k} {} grove{}')", k % 13, words.join(" "), k % 41)
        })
        .collect();
    format!("INSERT INTO F VALUES {}", values.join(", "))
}

/// The case of the table F of `ROWS` rows and its index FB, of `queries`.
fn case<'a>(name: &'a str, queries: &'a [&'a str]) -> Case<'a> {
    let filled = (0..ROWS)
        .step_by(500)
        .map(|first| inserted(first, first + 500))
        .chain(["CREATE INDEX FB ON F (B) USING fulltext".to_owned(), "UPDATE F SET B = 'changed amber' WHERE MOD(K, 89) = 5".to_owned()])
        .collect();
    Case {
        name,
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE F (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, B VARCHAR(200))",
        filled,
        // The rows changed last are counted too, so a member answering as
        // the primary does has applied the whole fill, and its ranks are
        // of the same documents.
        counted: "SELECT COUNT(*), SUM(G), COUNT(CASE WHEN B = 'changed amber' THEN 1 END) FROM F",
        queries,
        cut: "cut by rows of FB",
    }
}

/// Verifies: [EXTENSION] RULES.md D1577, D1578, D1508. TEXT_MATCHES and
/// CONTAINS through a full-text index, filtered further and under a
/// grouping, and Rank's read of the best rows give the same rows and
/// ranks, bit for bit, read on one node and spread over two members, on the primary
/// and on a backup, whose copies numbered the documents in their own order
/// of replay, and EXPLAIN shows the index cut by its rows.
#[test]
fn a_fulltext_index_spreads_cut_by_row() {
    compared(&case(
        "spread-fulltext",
        &[
            "SELECT K, G FROM F WHERE TEXT_MATCHES(B, 'grove4') AND G = 3",
            "SELECT G, COUNT(*) FROM F WHERE TEXT_MATCHES(B, 'grove6 cedar') AND G < 3 GROUP BY G",
            r#"SELECT K FROM F WHERE CONTAINS(B, '"grove3" | "grove8"') = 1 AND G = 5"#,
            RANKED,
        ],
    ));
}

/// The rows of `sql` read on `db`, member `at`, alone and spread over two
/// members, the part asserted to spread.
fn read_both_ways(db: &Database, sql: &str, at: usize) -> (Vec<String>, Vec<String>) {
    let (alone, spread_out) = (reader(db, "Y", 0), reader(db, "Y", 2));
    let expected = ordered(&alone, sql);
    assert!(eventually(|| spread(&spread_out, sql)), "node {at} spreads {sql}:\n{}", analyzed(&spread_out, sql));
    let found = ordered(&spread_out, sql);
    drop((alone.rollback(), spread_out.rollback()));
    (expected, found)
}

/// Verifies: [EXTENSION] RULES.md D1578, D1519. The primary holds rows a
/// writer inserted and has not committed, past every statement's snapshot,
/// so its index counts documents the backups' copies do not, and the
/// members' statistics differ: Rank read alone gives other ranks on the
/// primary than on a backup. Rank's read through the index, and calls of
/// Rank in a part of the table's scan, asked on either and spread over the
/// two others, still rank each row as that member alone does, bit for
/// bit, as each part ranks by the statistics its statement read there.
#[test]
fn rank_spread_over_members_of_other_statistics_ranks_as_read_alone() {
    let group = Group::new("spread-fulltext-statistics", 3);
    let queries = [RANKED, RANKED_KEPT];
    let case = case("spread-fulltext-statistics", &queries);
    made(&group, &case);
    let primary = group.primary();
    let writer = group.nodes[primary].db.session("Y");
    writer.run(&inserted(ROWS, ROWS + 3_000)).unwrap();
    let backup = (primary + 1) % 3;
    for sql in queries {
        let (on_primary, spread_from_primary) = read_both_ways(&group.nodes[primary].db, sql, primary);
        let (on_backup, spread_from_backup) = read_both_ways(&group.nodes[backup].db, sql, backup);
        assert_ne!(on_primary, on_backup, "the primary's statistics differ from the backup's: {sql}");
        assert_eq!(spread_from_primary, on_primary, "spread from the primary: {sql}");
        assert_eq!(spread_from_backup, on_backup, "spread from a backup: {sql}");
    }
    writer.rollback().unwrap();
    group.stop_all();
}
