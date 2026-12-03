use super::*;
use crate::catalog::QualifiedName;
use crate::hash::xxhash::xxh3_64;
use crate::physical::Watch;

/// The scan of table `t` of schema A.
fn scan(t: &str) -> Plan {
    Plan::SeqScan {
        watch: Watch::default(),
        table: QualifiedName { auth: "A".into(), ident: t.into() },
        columns: vec![0],
        rows: 0,
        cost: 0.0_f64,
        order: Vec::new(),
        backward: false,
        most: None,
        located: false,
    }
}

/// The form of `plan` built whole, each table by its text, as the
/// identifier was first made.
fn built(plan: &Plan) -> Vec<u8> {
    let mut form = Vec::new();
    let mut stack = vec![plan];
    while let Some(node) = stack.pop() {
        let inputs = inputs(node);
        // The tests' plans are scans and sorts alone.
        let (name, objects) =
            if let Plan::SeqScan { table, .. } = node { ("SeqScan", vec![table.to_string()]) } else { ("Sort", Vec::new()) };
        form.extend_from_slice(name.as_bytes());
        form.push(END);
        for object in objects {
            form.extend_from_slice(object.as_bytes());
            form.push(END);
        }
        form.extend_from_slice(&u64::try_from(inputs.len()).unwrap().to_le_bytes());
        stack.extend(inputs.into_iter().rev());
    }
    form
}

/// Verifies: [EXTENSION] RULES.md D2545. A plan's identifier streamed into
/// the hash as its nodes are walked is the XXH3-64 of the form built whole,
/// so the identifiers a database showed before stay as they were, and two
/// plans of different tables differ.
#[test]
fn the_streamed_form_hashes_as_the_form_built_whole() {
    let input = Box::new(scan("T"));
    let sorted = Plan::Sort { watch: Watch::default(), keys: Vec::new(), detail: Default::default(), input, most: None };
    for plan in [scan("T"), scan("a table of a longer name"), sorted] {
        assert_eq!(plan_id(&plan), xxh3_64(&built(&plan)));
    }
    assert_ne!(plan_id(&scan("T")), plan_id(&scan("U")));
}
