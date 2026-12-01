//! The XML indexes' parts spread, cut at rows (RULES.md D1575, D1508), as
//! every method's are compared (`indexes.rs`). The XML probe goes in the
//! part (`spread/fragment/plan/xml.rs`), and each XMLEXISTS goes as what
//! made it, which the member compiles again (`spread/fragment/calls.rs`,
//! D1509).

use super::{Case, compared, compared_in};

/// The statements filling T with orders, a gift in every seventh, each
/// at a time of no zone, then making its index `index` of `method`.
fn filled(index: &str, method: &str) -> Vec<String> {
    (0..3_000_usize)
        .step_by(300)
        .map(|first| {
            let values: Vec<String> = (first..first + 300)
                .map(|k| {
                    let gift = if k % 7 == 0 { "<gift/>" } else { "" };
                    let item = format!("<item price=\"{}\">{gift}<name>n{}</name></item>", k % 50, k % 4);
                    format!(
                        "({k}, XMLPARSE(DOCUMENT '<order id=\"{k}\" t=\"2024-01-02T0{}:30:00\">{item}</order>' STRIP WHITESPACE))",
                        k % 6
                    )
                })
                .collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain([format!("CREATE INDEX {index} ON T (X) USING {method}")])
        .collect()
}

/// Verifies: [EXTENSION] RULES.md D1575, D1508, D1509. Queries through an
/// `xml_path` and an `xml_property` index, each filtered further by its
/// XMLEXISTS and by a column, give the
/// same rows read on one node and spread over two members, on the primary
/// and on a backup, each member's dictionary its own, and EXPLAIN shows
/// the index cut by rows.
#[test]
fn xml_indexes_spread_cut_at_rows() {
    let queries = [
        "SELECT K FROM T WHERE XMLEXISTS('//item[name = \"n1\"]' PASSING BY REF X) AND MOD(K, 8) <> 7",
        "SELECT K FROM T WHERE XMLEXISTS('//order[.//gift]//item' PASSING BY REF X) AND K > 30",
    ];
    for (name, index, method, cut) in
        [("spread-xml-path", "XP", "XML_PATH", "cut by rows of XP"), ("spread-xml-property", "XR", "XML_PROPERTY", "cut by rows of XR")]
    {
        compared(&Case {
            name,
            tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER, X XML(DOCUMENT))",
            filled: filled(index, method),
            counted: "SELECT COUNT(*), SUM(K) FROM T",
            queries: &queries,
            cut,
        });
    }
}

/// Verifies: [DESIGN] RULES.md D1509. An XMLEXISTS whose meaning reads the
/// statement's implicit timezone, a time of no zone compared with one in
/// UTC, gives spread over two members, whose own sessions are in UTC, the
/// rows it gives read on one node in the asking session's zone, on the
/// primary and on a backup.
#[test]
fn an_xml_query_spreads_in_the_asking_sessions_time_zone() {
    compared_in(
        &Case {
            name: "spread-xml-zone",
            tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER, X XML(DOCUMENT))",
            filled: filled("XP", "XML_PATH"),
            counted: "SELECT COUNT(*), SUM(K) FROM T",
            queries: &["SELECT K, XMLEXISTS('/order[xs:dateTime(@t) lt xs:dateTime(\"2024-01-02T02:00:00Z\")]' PASSING BY REF X) FROM T \
                        WHERE XMLEXISTS('//item[name = \"n1\"]' PASSING BY REF X) AND K > 30"],
            cut: "cut by rows of XP",
        },
        &["SET TIME ZONE INTERVAL '02:00' HOUR TO MINUTE"],
    );
}
