//! The tables noted for the maintenance job and the asks for it
//! (RULES.md D29, D2810).

use crate::catalog::QualifiedName;
use crate::txn::Transactions;

/// Verifies: [DESIGN] RULES.md D29. Maintenance is due from a table's note,
/// looked at without a lock, until the tables noted are taken, each once.
#[test]
fn maintenance_is_due_from_a_note_until_taken() {
    let shared = Transactions::default();
    assert!(!shared.maintenance_due(), "none noted");
    let table = QualifiedName { auth: "A".into(), ident: "T".into() };
    shared.note_maintenance(&table);
    shared.note_maintenance(&table);
    assert!(shared.maintenance_due());
    assert_eq!(shared.take_maintenance().len(), 1);
    assert!(!shared.maintenance_due(), "taken");
}

/// Verifies: [DESIGN] RULES.md D2810. The job is asked for once a table
/// is noted, then not again until it takes the tables noted, and not while
/// it looks again itself.
#[test]
fn maintenance_is_asked_for_once_a_round() {
    let shared = Transactions::default();
    assert!(!shared.ask_maintenance(), "none noted");
    let table = QualifiedName { auth: "A".into(), ident: "T".into() };
    shared.note_maintenance(&table);
    assert!(shared.ask_maintenance(), "noted");
    shared.note_maintenance(&table);
    assert!(!shared.ask_maintenance(), "asked already");
    assert_eq!(shared.take_maintenance().len(), 1);
    shared.note_maintenance(&table);
    assert!(shared.ask_maintenance(), "noted after the take");
    shared.take_maintenance();
    shared.note_maintenance(&table);
    shared.maintenance_looks_again();
    assert!(!shared.ask_maintenance(), "the job looks again itself");
    shared.take_maintenance();
    shared.note_maintenance(&table);
    assert!(shared.ask_maintenance(), "taken again");
}
