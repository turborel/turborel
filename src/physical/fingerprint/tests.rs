use super::*;
use crate::catalog::QualifiedName;
use crate::hash::xxhash::xxh3_64;
use crate::logical::Expr;
use crate::physical::{JoinProbe, NearestRead, Preserved, Watch};

/// The scan of table `t` of schema A.
fn scan(t: &str) -> Plan {
    scanned(QualifiedName { auth: "A".into(), ident: t.into() })
}

/// The scan of `table`.
fn scanned(table: QualifiedName) -> Plan {
    Plan::SeqScan {
        watch: Watch::default(),
        table,
        columns: vec![0],
        rows: 0,
        cost: 0.0_f64,
        order: Vec::new(),
        backward: false,
        most: None,
        located: false,
    }
}

/// A read of `table` by index `index`, of the index alone if `covering`.
fn indexed(table: QualifiedName, index: &str, covering: bool) -> Plan {
    Plan::IndexScan {
        table,
        index: index.into(),
        method: crate::index::BTREE_METHOD.into(),
        probe: crate::index::Probe::All,
        slots: Vec::new(),
        runs: Vec::new(),
        reverse: false,
        columns: vec![0],
        detail: String::new(),
        est: 0.0_f64,
        cost: 0.0_f64,
        covering,
        located: false,
        decided: None,
        watch: Watch::default(),
    }
}

/// An index join of the scan of A.L with `table` by index `index`.
fn joined(table: QualifiedName, index: &str) -> Plan {
    Plan::IndexJoin {
        watch: Watch::default(),
        outer: Preserved::Inner,
        spatial: None,
        left: Box::new(scan("L")),
        table,
        index: index.into(),
        method: crate::index::BTREE_METHOD.into(),
        probe: JoinProbe::Prefix(vec![0].into_boxed_slice()),
        cond: None,
        width: 1,
        columns: vec![0].into_boxed_slice(),
        detail: "".into(),
        est: 1.0_f64,
        cost: 1.0_f64,
        located: false,
    }
}

/// A read of `table` nearest first by index `index`.
fn nearest(table: QualifiedName, index: &str) -> Plan {
    Plan::Nearest(Box::new(NearestRead {
        table,
        index: index.into(),
        position: 0,
        method: String::new(),
        columns: vec![0],
        located: false,
        width: 1,
        measure: Expr::Column(0),
        descending: false,
        condition: None,
        first: 1,
        detail: String::new(),
        cost: 0.0_f64,
        rows: 0.0_f64,
        cut: None,
        approximate: None,
        scale: None,
    }))
}

/// The form of `plan` built whole, each table and index by its `Display`
/// text, as the identifier was first made.
fn built(plan: &Plan) -> Vec<u8> {
    let mut form = Vec::new();
    let mut stack = vec![(plan, ())];
    while let Some((node, ())) = stack.pop() {
        let inputs = pushed(node, &mut stack, ());
        // The tests' plans are scans, index reads and sorts alone.
        let (name, objects) = if let Plan::SeqScan { table, .. } = node {
            ("SeqScan", vec![table.to_string()])
        } else if let Plan::IndexScan { table, index, covering, .. } = node {
            (if *covering { "IndexOnlyScan" } else { "IndexScan" }, vec![table.to_string(), index.clone()])
        } else if let Plan::IndexJoin { table, index, .. } = node {
            ("IndexJoin", vec![table.to_string(), index.to_string()])
        } else if let Plan::Nearest(read) = node {
            ("Nearest", vec![read.table.to_string(), read.index.clone()])
        } else {
            ("Sort", Vec::new())
        };
        form.extend_from_slice(name.as_bytes());
        form.push(END);
        for object in objects {
            form.extend_from_slice(object.as_bytes());
            form.push(END);
        }
        form.extend_from_slice(&u64::try_from(inputs).unwrap().to_le_bytes());
    }
    form
}

/// Verifies: [EXTENSION] RULES.md D2545. A plan's identifier streamed into
/// the hash as its nodes are walked, its tables' and indexes' names put in
/// as bytes, is the XXH3-64 of the form built whole by their `Display`, so
/// the identifiers a database showed before stay as they were. It holds of
/// each node whose names go in so, scans, index scans, index only scans,
/// index joins and nearest reads, alone and under a sort, of tables named
/// plainly, delimited, by a schema alone and longer than the hash's
/// buffer, by indexes named so too, and two plans of different tables or
/// indexes differ.
#[test]
fn the_streamed_form_hashes_as_the_form_built_whole() {
    let name = |auth: &str, ident: &str| QualifiedName { auth: auth.into(), ident: ident.into() };
    let long = "N".repeat(300);
    let names =
        [name("A", "T"), name("A", "a table of a longer name"), name("My \"Schema\"", "t.\"x\""), name("A", ""), name(&long, &long)];
    let sorted = |input: Plan| Plan::Sort {
        watch: Watch::default(),
        keys: Vec::new(),
        detail: String::default(),
        input: Box::new(input),
        most: None,
    };
    for table in names {
        let mut plans = vec![scanned(table.clone())];
        for index in ["I", "\"an index\"", long.as_str()] {
            plans.extend([indexed(table.clone(), index, false), indexed(table.clone(), index, true)]);
            plans.extend([joined(table.clone(), index), nearest(table.clone(), index)]);
        }
        for plan in plans {
            assert_eq!(plan_id(&plan), xxh3_64(&built(&plan)), "{table}");
            let plan = sorted(plan);
            assert_eq!(plan_id(&plan), xxh3_64(&built(&plan)), "{table}");
        }
    }
    assert_ne!(plan_id(&scan("T")), plan_id(&scan("U")));
    assert_ne!(plan_id(&indexed(name("A", "T"), "I", false)), plan_id(&indexed(name("A", "T"), "J", false)));
}
