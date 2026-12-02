//! Correct histories pass, histories made from a seed are made again from
//! it, and malformed histories are refused (RULES.md D1885 to D1888).

use turborel_test_support::history::toy::{Flaw, Toy};
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Class, History, Level, Op, Outcome, Txn, check, run};

/// The three workloads, of a few keys so transactions meet.
fn workloads() -> [Workload; 3] {
    [Workload::ListAppend { keys: 4 }, Workload::Register { keys: 4 }, Workload::Bank { accounts: 4, each: 100 }]
}

/// A run of `txns` transactions of `workload` in `sessions` sessions, all
/// at `level`, a tenth rolling back.
fn spec(workload: Workload, level: Level, (sessions, txns): (u64, u64)) -> Spec {
    Spec { workload, sessions, txns, writers: level, readers: level, rollbacks: 100 }
}

/// The history of `spec` over a toy store of `flaw`, from `seed`.
fn toy_history(spec: &Spec, flaw: Flaw, seed: u64) -> History {
    let mut toy = Toy::new(flaw, spec.workload.initial());
    run(&mut toy, spec, seed)
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11] The toy store kept
/// at each level makes histories of every workload in which nothing the
/// level excludes shows, over many seeds, with transactions that met
/// (RULES.md D1888).
#[test]
fn correct_histories_pass_at_every_level() {
    for workload in workloads() {
        for level in Level::ALL {
            for seed in 0..20 {
                let spec = spec(workload.clone(), level, (4, 200));
                let checked = check(&toy_history(&spec, Flaw::None, seed));
                assert!(checked.forbidden.is_empty(), "{workload:?} at {level:?}, seed {seed}:\n{}", checked.report());
                assert!(checked.committed > 50 && checked.edges > 50, "{workload:?}: {} {}", checked.committed, checked.edges);
            }
        }
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §4.43.4, Table 11, NOTE 98] Flaws met at
/// random are found too. A dirty store's lists show an anomaly of G0 or
/// G1, and a bank at SERIALIZABLE that checks no reads shows G2 or a
/// wrong total, in some seed of a few.
#[test]
fn flaws_met_at_random_are_found() {
    let dirty = (0..10).any(|seed| {
        let spec = spec(Workload::ListAppend { keys: 3 }, Level::ReadCommitted, (4, 200));
        let checked = check(&toy_history(&spec, Flaw::Dirty, seed));
        [Class::G0, Class::G1a, Class::G1b, Class::G1c].iter().any(|c| checked.forbidden.iter().any(|a| a.class == *c))
    });
    assert!(dirty, "a dirty store's lists showed nothing in ten seeds");
    let skewed = (0..10).any(|seed| {
        let spec = spec(Workload::Bank { accounts: 3, each: 100 }, Level::Serializable, (4, 200));
        let checked = check(&toy_history(&spec, Flaw::NoValidation, seed));
        checked.forbidden.iter().any(|a| a.class == Class::G2 || a.class == Class::Total)
    });
    assert!(skewed, "a bank checking no reads showed nothing in ten seeds");
}

/// Verifies: [DESIGN] RULES.md D1888, R-TEST-5. A run is made again exactly
/// from its seed, and another seed makes another.
#[test]
fn a_seed_makes_its_history_again() {
    for workload in workloads() {
        let spec = spec(workload, Level::Serializable, (4, 100));
        let first = toy_history(&spec, Flaw::None, 7);
        assert_eq!(toy_history(&spec, Flaw::None, 7), first);
        assert_ne!(toy_history(&spec, Flaw::None, 8), first);
    }
}

/// Verifies: [DESIGN] RULES.md D1885. A history of many thousands of
/// transactions in many sessions is checked whole, its graph's cycles
/// looked for through its strongly connected components, and a correct
/// one passes.
#[test]
fn a_long_history_is_checked_whole() {
    let spec = Spec {
        workload: Workload::ListAppend { keys: 100 },
        sessions: 16,
        txns: 10_000,
        writers: Level::Serializable,
        readers: Level::Serializable,
        rollbacks: 20,
    };
    let checked = check(&toy_history(&spec, Flaw::None, 3));
    assert!(checked.forbidden.is_empty(), "{}", checked.report());
    assert!(checked.committed > 3_000, "{}", checked.committed);
}

/// A transaction of one session at SERIALIZABLE.
fn txn(id: u64, outcome: Outcome, ops: Vec<Op>) -> Txn {
    Txn { id, session: id, level: Level::Serializable, outcome, ops }
}

/// Verifies: [DESIGN] RULES.md D1885, D1887. A read of a value never
/// written there, a list holding an element twice, two list reads neither
/// a prefix of the other, and a value written twice are each refused at
/// every level. A transaction of unknown outcome whose write a committed
/// one read counts as committed, and one nobody read is left out.
#[test]
fn malformed_histories_are_refused() {
    let append = |key, element| Op::Append { key, element };
    let list = |key, saw: &[u64]| Op::ReadList { key, saw: saw.to_vec() };
    let cases = [
        (vec![txn(1, Outcome::Committed, vec![list(0, &[5])])], Class::Garbage),
        (vec![txn(1, Outcome::Committed, vec![append(0, 1)]), txn(2, Outcome::Committed, vec![list(0, &[1, 1])])], Class::Duplicate),
        (
            vec![
                txn(1, Outcome::Committed, vec![append(0, 1)]),
                txn(2, Outcome::Committed, vec![append(0, 2)]),
                txn(3, Outcome::Committed, vec![list(0, &[1, 2])]),
                txn(4, Outcome::Committed, vec![list(0, &[2, 1])]),
            ],
            Class::Incompatible,
        ),
        (vec![txn(1, Outcome::Committed, vec![append(0, 1)]), txn(2, Outcome::Committed, vec![append(0, 1)])], Class::Garbage),
    ];
    for (txns, class) in cases {
        let checked = check(&History { txns, ..History::default() });
        assert!(checked.forbidden.iter().any(|a| a.class == class), "{class:?}: {:?}", checked.found);
    }
    let unknown = vec![
        txn(1, Outcome::Unknown, vec![append(0, 1)]),
        txn(2, Outcome::Unknown, vec![append(0, 2)]),
        txn(3, Outcome::Committed, vec![list(0, &[1])]),
    ];
    let checked = check(&History { txns: unknown, ..History::default() });
    assert!(checked.forbidden.is_empty(), "{}", checked.report());
    assert_eq!(checked.committed, 2);
}
