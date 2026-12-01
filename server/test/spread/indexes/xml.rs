//! The XML indexes' parts spread, cut at rows (RULES.md D1575, D1508), as
//! every method's are compared (`indexes.rs`). The XML probe goes in the
//! part (`spread/fragment/plan/xml.rs`).

use super::{Case, compared};

/// The statements filling T with orders, a gift in every seventh, then
/// making its index `index` of `method`.
fn filled(index: &str, method: &str) -> Vec<String> {
    (0..3_000_usize)
        .step_by(300)
        .map(|first| {
            let values: Vec<String> = (first..first + 300)
                .map(|k| {
                    let gift = if k % 7 == 0 { "<gift/>" } else { "" };
                    let item = format!("<item price=\"{}\">{gift}<name>n{}</name></item>", k % 50, k % 4);
                    format!("({k}, XMLPARSE(DOCUMENT '<order id=\"{k}\">{item}</order>' STRIP WHITESPACE))")
                })
                .collect();
            format!("INSERT INTO T VALUES {}", values.join(", "))
        })
        .chain([format!("CREATE INDEX {index} ON T (X) USING {method}")])
        .collect()
}

/// Verifies: [EXTENSION] RULES.md D1575, D1508. Queries through an
/// `xml_path` and an `xml_property` index, each filtered further, give the
/// same rows read on one node and spread over two members, on the primary
/// and on a backup, each member's dictionary its own, and EXPLAIN shows
/// the index cut by rows.
#[test]
fn xml_indexes_spread_cut_at_rows() {
    let queries = [
        "SELECT K FROM T WHERE XMLEXISTS('//item[@price > 40]' PASSING BY REF X) AND MOD(K, 3) = 0",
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
