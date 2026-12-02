//! Each anomaly class planted in the toy store, by a schedule written out,
//! of each workload, and found (RULES.md D1885, D1888). A schedule's
//! reads and writes are a list's reads and appends, a register's reads and
//! writes, or a bank's, whose writes move amounts. The same schedule at a
//! level that allows its anomaly finds it but does not forbid it
//! (RULES.md D1886).

use turborel_test_support::history::toy::{Flaw, Toy};
use turborel_test_support::history::workloads::Workload;
use turborel_test_support::history::{Action, Checked, Class, Key, Level, Value, check, play};

/// A workload, as a schedule writes it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    Lists,
    Registers,
    Bank,
}

const SHAPES: [Shape; 3] = [Shape::Lists, Shape::Registers, Shape::Bank];

impl Shape {
    /// Its workload, of two keys, a bank's holding 10 each.
    fn workload(self) -> Workload {
        match self {
            Shape::Lists => Workload::ListAppend { keys: 2 },
            Shape::Registers => Workload::Register { keys: 2 },
            Shape::Bank => Workload::Bank { accounts: 2, each: 10 },
        }
    }

    /// A write of `value`, holding `amount` in a bank.
    fn w(self, key: Key, value: Value, amount: i64) -> Action {
        match self {
            Shape::Lists => Action::Append(key, value),
            Shape::Registers => Action::Write(key, value, 0),
            Shape::Bank => Action::Write(key, value, amount),
        }
    }

    /// A read.
    fn r(self, key: Key) -> Action {
        if self == Shape::Lists { Action::ReadList(key) } else { Action::Read(key) }
    }
}

/// Plays `script` of `shape` over a toy store of `flaw`, with final reads
/// of both keys, and checks its history.
fn planted(shape: Shape, flaw: Flaw, script: &[(u64, Action)]) -> Checked {
    let workload = shape.workload();
    let mut toy = Toy::new(flaw, workload.initial());
    let finals = [(9, Action::Begin(Level::Serializable)), (9, shape.r(0)), (9, shape.r(1)), (9, Action::Commit)];
    let all: Vec<(u64, Action)> = script.iter().chain(&finals).copied().collect();
    check(&play(&mut toy, &all, workload.bank(), workload.lists()))
}

/// Begins sessions 1 and 2 at `level`, then `rest`.
fn both(level: Level, rest: &[(u64, Action)]) -> Vec<(u64, Action)> {
    [(1, Action::Begin(level)), (2, Action::Begin(level))].iter().chain(rest).copied().collect()
}

/// Two transactions write both keys in opposite orders, each version in
/// place as written, so each key's order puts a different one first.
fn dirty_writes(s: Shape, level: Level) -> Checked {
    let w = |key, value, amount| s.w(key, value, amount);
    let script =
        both(level, &[(1, w(0, 1, 9)), (2, w(0, 2, 12)), (2, w(1, 3, 8)), (1, w(1, 4, 11)), (1, Action::Commit), (2, Action::Commit)]);
    planted(s, Flaw::Dirty, &script)
}

/// A read of a version whose writer then rolls back.
fn aborted_read(s: Shape, level: Level) -> Checked {
    let script = both(level, &[(1, s.w(0, 1, 9)), (2, s.r(0)), (1, Action::Abort), (2, Action::Commit)]);
    planted(s, Flaw::Dirty, &script)
}

/// A read of a version its writer then writes over.
fn intermediate_read(s: Shape, level: Level) -> Checked {
    let script = both(level, &[(1, s.w(0, 1, 9)), (2, s.r(0)), (1, s.w(0, 2, 8)), (1, Action::Commit), (2, Action::Commit)]);
    planted(s, Flaw::Dirty, &script)
}

/// Each transaction reads the other's write before either commits.
fn circular_flow(s: Shape, level: Level) -> Checked {
    let script = both(level, &[(1, s.w(0, 1, 9)), (2, s.w(1, 2, 11)), (1, s.r(1)), (2, s.r(0)), (1, Action::Commit), (2, Action::Commit)]);
    planted(s, Flaw::Dirty, &script)
}

/// One reads a key, another changes both keys and commits, and the first
/// reads the other key, read skew.
fn read_skew(s: Shape, level: Level) -> Checked {
    let script = both(level, &[(1, s.r(0)), (2, s.w(0, 1, 5)), (2, s.w(1, 2, 15)), (2, Action::Commit), (1, s.r(1)), (1, Action::Commit)]);
    planted(s, Flaw::FreshReads, &script)
}

/// Each reads both keys and writes one, write skew.
fn write_skew(s: Shape, level: Level) -> Checked {
    let reads = [(1, s.r(0)), (1, s.r(1)), (2, s.r(0)), (2, s.r(1))];
    let writes = [(1, s.w(0, 1, 0)), (2, s.w(1, 2, 0)), (1, Action::Commit), (2, Action::Commit)];
    let rest: Vec<(u64, Action)> = reads.into_iter().chain(writes).collect();
    planted(s, Flaw::NoValidation, &both(level, &rest))
}

/// Asserts `checked` forbids `class`.
fn forbids(checked: &Checked, class: Class, shape: Shape) {
    assert!(checked.forbidden.iter().any(|a| a.class == class), "{shape:?}: {class:?} not forbidden: {:?}", checked.found);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4] No update is lost at any level,
/// so dirty writes, G0, are found in a list-append history (RULES.md
/// D1885).
#[test]
fn dirty_writes_are_found_in_lists() {
    forbids(&dirty_writes(Shape::Lists, Level::ReadUncommitted), Class::G0, Shape::Lists);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4] The same of registers.
#[test]
fn dirty_writes_are_found_in_registers() {
    forbids(&dirty_writes(Shape::Registers, Level::ReadUncommitted), Class::G0, Shape::Registers);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4] The same of a bank.
#[test]
fn dirty_writes_are_found_in_a_bank() {
    forbids(&dirty_writes(Shape::Bank, Level::ReadUncommitted), Class::G0, Shape::Bank);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] P1 is not possible
/// at READ COMMITTED, so a read of a rolled back write, G1a, is found in
/// a list-append history.
#[test]
fn aborted_reads_are_found_in_lists() {
    forbids(&aborted_read(Shape::Lists, Level::ReadCommitted), Class::G1a, Shape::Lists);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same of registers.
#[test]
fn aborted_reads_are_found_in_registers() {
    forbids(&aborted_read(Shape::Registers, Level::ReadCommitted), Class::G1a, Shape::Registers);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same of a bank.
#[test]
fn aborted_reads_are_found_in_a_bank() {
    forbids(&aborted_read(Shape::Bank, Level::ReadCommitted), Class::G1a, Shape::Bank);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] P1 is not possible
/// at READ COMMITTED, so a read of a version its writer wrote over, G1b,
/// is found in a list-append history.
#[test]
fn intermediate_reads_are_found_in_lists() {
    forbids(&intermediate_read(Shape::Lists, Level::ReadCommitted), Class::G1b, Shape::Lists);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same of registers.
#[test]
fn intermediate_reads_are_found_in_registers() {
    forbids(&intermediate_read(Shape::Registers, Level::ReadCommitted), Class::G1b, Shape::Registers);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same of a bank.
#[test]
fn intermediate_reads_are_found_in_a_bank() {
    forbids(&intermediate_read(Shape::Bank, Level::ReadCommitted), Class::G1b, Shape::Bank);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] P1 is not possible
/// at READ COMMITTED, so two transactions reading each other's writes,
/// G1c, are found in a list-append history.
#[test]
fn circular_information_flow_is_found_in_lists() {
    forbids(&circular_flow(Shape::Lists, Level::ReadCommitted), Class::G1c, Shape::Lists);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same of registers.
#[test]
fn circular_information_flow_is_found_in_registers() {
    forbids(&circular_flow(Shape::Registers, Level::ReadCommitted), Class::G1c, Shape::Registers);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same of a bank.
#[test]
fn circular_information_flow_is_found_in_a_bank() {
    forbids(&circular_flow(Shape::Bank, Level::ReadCommitted), Class::G1c, Shape::Bank);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] P2 is not possible
/// at REPEATABLE READ, so read skew, G-single, is found in a list-append
/// history.
#[test]
fn read_skew_is_found_in_lists() {
    forbids(&read_skew(Shape::Lists, Level::RepeatableRead), Class::GSingle, Shape::Lists);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same of registers.
#[test]
fn read_skew_is_found_in_registers() {
    forbids(&read_skew(Shape::Registers, Level::RepeatableRead), Class::GSingle, Shape::Registers);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same of a bank,
/// whose audit also reads a total that never was.
#[test]
fn read_skew_is_found_in_a_bank() {
    let checked = read_skew(Shape::Bank, Level::RepeatableRead);
    forbids(&checked, Class::GSingle, Shape::Bank);
    forbids(&checked, Class::Total, Shape::Bank);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11, NOTE 98] SERIALIZABLE
/// is serializable, so write skew, G2, is found in a list-append history.
#[test]
fn write_skew_is_found_in_lists() {
    forbids(&write_skew(Shape::Lists, Level::Serializable), Class::G2, Shape::Lists);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11, NOTE 98] The same of
/// registers.
#[test]
fn write_skew_is_found_in_registers() {
    forbids(&write_skew(Shape::Registers, Level::Serializable), Class::G2, Shape::Registers);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11, NOTE 98] The same of
/// a bank.
#[test]
fn write_skew_is_found_in_a_bank() {
    forbids(&write_skew(Shape::Bank, Level::Serializable), Class::G2, Shape::Bank);
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] Each class is
/// forbidden only at the levels that exclude it. Planted at the strongest
/// level that allows it, each is found but not forbidden. G0 is forbidden
/// even at READ UNCOMMITTED (RULES.md D1886).
#[test]
fn each_anomaly_is_forbidden_only_where_its_level_excludes_it() {
    type Planter = fn(Shape, Level) -> Checked;
    let allowed: [(Planter, Level, Class); 5] = [
        (aborted_read, Level::ReadUncommitted, Class::G1a),
        (intermediate_read, Level::ReadUncommitted, Class::G1b),
        (circular_flow, Level::ReadUncommitted, Class::G1c),
        (read_skew, Level::ReadCommitted, Class::GSingle),
        (write_skew, Level::RepeatableRead, Class::G2),
    ];
    for shape in SHAPES {
        for (plant, level, class) in allowed {
            let checked = plant(shape, level);
            assert!(checked.found(class), "{shape:?} at {level:?}: {class:?} not found: {:?}", checked.found);
            assert!(checked.forbidden.iter().all(|a| a.class != class), "{shape:?} at {level:?}: {}", checked.report());
        }
        forbids(&dirty_writes(shape, Level::ReadUncommitted), Class::G0, shape);
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The same schedules on
/// the toy store without its flaws show nothing their levels exclude, as
/// the store refuses or orders what would have made the anomaly.
#[test]
fn the_same_schedules_without_the_flaws_show_nothing_forbidden() {
    for shape in SHAPES {
        let workload = shape.workload();
        type Planter = fn(Shape, Level) -> Checked;
        let schedules: [(Planter, Level); 2] = [(read_skew, Level::RepeatableRead), (write_skew, Level::Serializable)];
        for (plant, level) in schedules {
            let flawed = plant(shape, level);
            assert!(!flawed.forbidden.is_empty(), "{shape:?}: the flaw planted nothing");
        }
        let mut toy = Toy::new(Flaw::None, workload.initial());
        let script = both(Level::Serializable, &[(1, shape.r(0)), (1, shape.r(1)), (2, shape.r(0)), (2, shape.r(1))]);
        let rest = [(1, shape.w(0, 1, 0)), (2, shape.w(1, 2, 0)), (1, Action::Commit), (2, Action::Commit)];
        let all: Vec<(u64, Action)> = script.into_iter().chain(rest).collect();
        let checked = check(&play(&mut toy, &all, None, workload.lists()));
        assert!(checked.forbidden.is_empty(), "{shape:?}: {}", checked.report());
    }
}

/// Verifies: [DESIGN] RULES.md D1885. A failure names its class, its
/// transactions with their sessions and levels, and each edge of a
/// shortest cycle with its key and versions, so it can be read without
/// the history.
#[test]
fn a_report_names_the_cycle_edge_by_edge() {
    let checked = circular_flow(Shape::Registers, Level::ReadCommitted);
    let report = checked.report();
    let g1c = checked.forbidden.iter().find(|a| a.class == Class::G1c).unwrap();
    assert_eq!(g1c.edges.len(), 2, "{report}");
    assert!(report.contains("G1c, a cycle of 2 edges"), "{report}");
    assert!(report.contains("-wr->") && report.contains("session 1, READ COMMITTED"), "{report}");
    assert!(report.contains("wrote key 1 as 2, which T1 read"), "{report}");
}
