//! The json index's parts spread, cut at its documents (RULES.md D1574,
//! D1508), as every method's are compared (`indexes.rs`). Each call of a
//! JSON query operator goes in the part as what made it, and the member
//! makes it again (`spread/fragment/calls.rs`, D1509).

use super::{Case, compared, compared_in};

/// The statements filling D with 20,000 documents of 40 kinds, each a
/// time of no zone and one in UTC, then making its json index.
fn filled() -> Vec<String> {
    (0..20_000_usize)
        .step_by(500)
        .map(|first| {
            let values: Vec<String> = (first..first + 500)
                .map(|n| {
                    format!(
                        r#"({n}, '{{"kind":"k{}","n":{},"tags":["t{}"],"t":"2024-01-02 0{}:30:00","u":"2024-01-02 02:00:00+00:00"}}')"#,
                        n % 40,
                        n % 13,
                        n % 3,
                        n % 6
                    )
                })
                .collect();
            format!("INSERT INTO D VALUES {}", values.join(", "))
        })
        .chain(["CREATE INDEX D_DOC ON D (DOC) USING json".to_owned()])
        .collect()
}

/// The schema statement of D.
const TABLES: &str = "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE D (ID INTEGER NOT NULL, DOC VARCHAR(200))";

/// Verifies: [EXTENSION] RULES.md D1574, D1508, D1509. Calls of
/// JSON_EXISTS and JSON_VALUE through a json index, each filtered further
/// by its call and by a column, give the same rows read on one node and
/// spread over two members, on the primary and on a backup, and EXPLAIN
/// shows the index cut by its documents.
#[test]
fn a_json_index_spreads_cut_at_its_documents() {
    compared(&Case {
        name: "spread-json",
        tables: TABLES,
        filled: filled(),
        counted: "SELECT COUNT(*), SUM(ID) FROM D",
        queries: &[
            "SELECT ID FROM D WHERE JSON_EXISTS(DOC, 'lax $ ? (@.n == 3)') AND MOD(ID, 5) <> 4",
            "SELECT COUNT(*) FROM D WHERE JSON_VALUE(DOC, 'lax $.kind') = 'k2' AND ID > 1000",
            "SELECT ID FROM D WHERE JSON_VALUE(DOC, 'lax $.kind') = 'k7' AND ID > 1000",
        ],
        cut: "cut by documents of D_DOC",
    });
}

/// Verifies: [DESIGN] RULES.md D1509. A call whose meaning reads the
/// session's time zone, a time of no zone taken in it, gives spread over
/// two members, whose own sessions are in UTC, the rows it gives read on
/// one node in the asking session's zone, on the primary and on a backup.
#[test]
fn a_json_call_spreads_in_the_asking_sessions_time_zone() {
    compared_in(
        &Case {
            name: "spread-json-zone",
            tables: TABLES,
            filled: filled(),
            counted: "SELECT COUNT(*), SUM(ID) FROM D",
            queries: &["SELECT ID, JSON_EXISTS(DOC, 'lax $ ? (@.t.datetime() < @.u.datetime())') FROM D \
                        WHERE JSON_VALUE(DOC, 'lax $.kind') = 'k3' AND ID > 1000"],
            cut: "cut by documents of D_DOC",
        },
        &["SET TIME ZONE INTERVAL '02:00' HOUR TO MINUTE"],
    );
}
