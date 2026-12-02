//! A query reading through an index of each method spreads its parts over
//! the members of its replica group, each member cutting its own copy of
//! the index where the asking node cut its own (RULES.md D1508, D1570).
//! Each method's cases are in a file of their own, and each compares the
//! rows a query gives read on one node with those it gives spread over the
//! two other members, on the primary and on a backup.

mod btree;
mod fulltext;
mod graph;
mod hash;
mod hybrid;
mod ivf;
mod json;
mod rtree;
mod sparse;
mod xml;

use turborel::db::Database;
use turborel::error::Code;
use turborel_test_support::database::rows;

use super::group::Group;
use super::{analyzed, ordered, reader, shown, spread};
use crate::replication::eventually;

/// What a case of a method makes and asks. `tables` is the schema
/// statement of user Y's tables, `filled` the statements Y runs to fill
/// them and make their indexes, each index made once the rows before it
/// are committed, `counted` a query of the rows every member
/// must hold before the queries are asked, and `queries` the queries each
/// read through an index of the method. Each query filters its index's
/// rows further, as a part whose members give back every row they read
/// gains nothing and is not spread (RULES.md D1518). Its filter raises no
/// error, as a conjunct that may raise one is checked of every row and
/// keeps the table's scan.
pub(crate) struct Case<'a> {
    /// The name of the replica group, unique among the tests.
    pub(crate) name: &'a str,
    /// The schema statement making the tables.
    pub(crate) tables: &'a str,
    /// The statements filling them and making their indexes.
    pub(crate) filled: Vec<String>,
    /// A query every member must answer as the primary does first.
    pub(crate) counted: &'a str,
    /// The queries compared, each reading through the method's index.
    pub(crate) queries: &'a [&'a str],
    /// What EXPLAIN of each query shows of its index's cut.
    pub(crate) cut: &'a str,
}

/// Makes `case`'s owner and tables on the primary of `group`, fills them,
/// and waits for every member to hold them. A try a view change cut short
/// is dropped first, so the next starts over.
fn made(group: &Group, case: &Case<'_>) {
    group.on_primary(|db: &Database| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            db.create_user("OWNER", b"x").map_err(|e| e.code)?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Group::begun(db)?;
        db.schema(case.tables).map_err(|e| e.code)?;
        let s = db.session("Y");
        for sql in &case.filled {
            // An index is made outside a transaction, after the rows.
            if sql.starts_with("CREATE") {
                s.commit().map_err(|e| e.code)?;
            }
            s.run(sql).map_err(|e| e.code)?;
        }
        s.commit().map_err(|e| e.code)
    });
    // A database opened again refuses the sessions begun before it (RULES.md
    // D1413), so each look takes a session of its own.
    let mut expected = Err(Code::Connection);
    assert!(eventually(|| {
        expected = rows(&group.nodes[group.primary()].db.session("Y"), case.counted);
        expected.is_ok()
    }));
    for node in &group.nodes {
        assert!(eventually(|| rows(&node.db.session("Y"), case.counted) == expected), "{}: {:?}", case.name, node.kept.all());
    }
}

/// Asserts that each of `case`'s queries gives the same rows read on one
/// node and spread over the two other members, on the primary and on a
/// backup, that EXPLAIN shows its index's cut and EXPLAIN ANALYZE that
/// members gave morsels.
pub(crate) fn compared(case: &Case<'_>) {
    compared_in(case, &[]);
}

/// As `compared`, each reading session having run `settings` first, which
/// the members' own sessions have not.
pub(crate) fn compared_in(case: &Case<'_>, settings: &[&str]) {
    let group = Group::new(case.name, 3);
    made(&group, case);
    let primary = group.primary();
    for at in [primary, (primary + 1) % 3] {
        let db = &group.nodes[at].db;
        let (alone, spread_out) = (reader(db, "Y", 0), reader(db, "Y", 2));
        for set in settings {
            alone.run(set).unwrap();
            spread_out.run(set).unwrap();
        }
        for sql in case.queries {
            let expected = ordered(&alone, sql);
            assert!(!expected.is_empty(), "{}: {sql} finds rows", case.name);
            // The statistics the planner reads are kept as the rows and
            // the index's entries come, so the plan is looked at until it
            // reads through the index.
            let planned = || shown(&spread_out, &format!("EXPLAIN {sql}")).unwrap();
            let cut = |plan: &str| plan.contains(case.cut) && plan.contains("spread over up to 2 members");
            assert!(eventually(|| cut(&planned())), "{} node {at}: {sql}:\n{}", case.name, planned());
            assert!(eventually(|| spread(&spread_out, sql)), "{} node {at} spreads {sql}:\n{}", case.name, analyzed(&spread_out, sql));
            assert_eq!(ordered(&spread_out, sql), expected, "{} node {at}: {sql}", case.name);
            drop((alone.rollback(), spread_out.rollback()));
        }
    }
    group.stop_all();
}
