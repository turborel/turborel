//! The examples of the Operator's Guide's chapter of spreading queries,
//! run as printed, on a group of three members in one process, as the
//! chapter of replication's are (`replication.rs`).

use super::replication::{connected, eventually, member, owned, ports, settled};
use super::{Client, Example, examples};
use crate::common::Scratch;

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D1513, D1517. The examples of
/// the chapter of spreading queries run as printed, by OWNER on member 1
/// as it serves, its links to the others up, over a table ORDERS of 2,000
/// rows in ten regions, and a table READINGS the first example makes and
/// reads through its index (RULES.md D1570).
#[test]
fn the_spreading_examples_run_as_printed() {
    let scratch = Scratch::new("manual-spreading");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let group: Vec<_> = (1..=3).map(|me| member(&scratch, me, &ports, &runtime)).collect();
    let first = &group[0];
    assert!(eventually(|| first.replica.driver().serving().is_some()));
    owned(&first.db);
    assert!(eventually(|| connected(&first.db) == Some(3)), "its links are up");
    assert!(eventually(|| settled(&group)), "the group settles in one view");
    first
        .db
        .schema(
            "CREATE SCHEMA AUTHORIZATION OWNER CREATE TABLE ORDERS (ID INTEGER NOT NULL PRIMARY KEY, REGION VARCHAR(10), AMOUNT INTEGER)",
        )
        .unwrap();
    let s = first.db.session("OWNER");
    let values: Vec<String> = (0..2_000).map(|n| format!("({n}, 'region {}', {})", n % 10, n * 7 % 500)).collect();
    s.run(&format!("INSERT INTO ORDERS VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    drop(s);
    let mut owner = Client::of(&first.db, "OWNER");
    let page = "operator/13-spreading.md";
    let all = examples(page);
    for (n, example) in all.iter().enumerate() {
        let Example::Sql { sql, shown: printed } = example else { continue };
        let shown = owner.shown(sql);
        assert_eq!(Some(shown.as_str()), printed.as_deref(), "{page}, example {n}:\n{sql}");
    }
    assert_eq!(all.iter().filter(|e| matches!(e, Example::Sql { .. })).count(), 2, "it shows its examples' output");
    drop(owner);
    for m in group {
        m.replica.stop(&m.db).unwrap();
        m.db.close().unwrap();
    }
}
