//! A member behind the part it is asked (RULES.md D1512, D1519). A member
//! serves a part only once it has applied the log through the part's
//! position, waiting a bounded time for that. Past the bound it declines,
//! and the node that asked reads the part itself, so the query gives its
//! rows with no error. A test hook holds the members behind on one table.

use turborel::parts::behind::hold_behind;
use turborel_test_support::database::rows;

use super::group::Group;
use super::{analyzed, ordered, reader, spread};
use crate::replication::eventually;

/// The table the members are held behind on, as its name prints.
const HELD: &str = "Y.LAGGED";

/// The query compared.
const QUERY: &str = "SELECT K, V FROM LAGGED WHERE V < 300 ORDER BY K";

/// Verifies: [EXTENSION] RULES.md D1512, D1519. A part every member is
/// held behind on, each waiting its bound for the log and then declining,
/// is read on the node that asked: the rows are those read on one node,
/// no error is raised, EXPLAIN ANALYZE shows its morsels read here and
/// none on members. Let go, the members give morsels again.
#[test]
fn a_part_its_members_are_behind_on_is_read_where_it_was_asked() {
    let group = Group::new("spread-behind", 3);
    group.on_primary(|db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            Group::user(db, "OWNER")?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Group::begun(db)?;
        db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE LAGGED (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").map_err(|e| e.code)?;
        let s = db.session("Y");
        for first in (0..3_000).step_by(500) {
            let values: Vec<String> = (first..first + 500).map(|k| format!("({k}, {})", (k * 37) % 3_000)).collect();
            s.run(&format!("INSERT INTO LAGGED VALUES {}", values.join(", "))).map_err(|e| e.code)?;
        }
        s.commit().map_err(|e| e.code)
    });
    for node in &group.nodes {
        let s = node.db.session("Y");
        assert!(eventually(|| rows(&s, "SELECT COUNT(*) FROM LAGGED") == Ok(vec!["3000".to_owned()])), "{:?}", node.kept.all());
    }
    let db = &group.nodes[group.primary()].db;
    let (alone, spread_out) = (reader(db, "Y", 0), reader(db, "Y", 2));
    let expected = ordered(&alone, QUERY);
    assert!(eventually(|| spread(&spread_out, QUERY)), "{}", analyzed(&spread_out, QUERY));
    hold_behind(Some(HELD));
    let (found, shown) = (ordered(&spread_out, QUERY), analyzed(&spread_out, QUERY));
    hold_behind(None);
    assert_eq!(found, expected);
    assert!(shown.contains("rerun here=") && !shown.contains("morsels on members="), "{shown}");
    assert!(eventually(|| spread(&spread_out, QUERY)), "{}", analyzed(&spread_out, QUERY));
    drop((alone, spread_out));
    group.stop_all();
}
