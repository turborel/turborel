//! Unit tests of the conditions' cache (`conditions.rs`, RULES.md D3859).

use std::sync::Arc;

use super::{Asked, BUDGET_SHARE, BY_BUDGET, ConditionCache, Kept, bound, joined};
use crate::index::Probe;
use crate::memory::{MemoryBudget, Yields};
use crate::storage::{Condition, Conjunct, Conjunction, Threshold};
use crate::value::{Binary, CompOp, Decimal, Value};

/// `column < n`.
fn less(column: usize, n: i128) -> Conjunct {
    Conjunct::Condition(Condition {
        columns: vec![column],
        probe: Probe::Compare { op: CompOp::Lt, value: Value::Exact(Decimal::new(n, 0)) },
    })
}

/// The name of the condition of `conjuncts`.
fn asked(conjuncts: Vec<Conjunct>) -> Option<Asked> {
    Asked::of(&Conjunction(conjuncts))
}

/// Verifies: [DESIGN] RULES.md D3859, a condition's name. Its conjuncts in
/// another order name the same condition, another constant another. A
/// sort's bound, a constant not spelled whole or a condition of no
/// conjunct is not named.
#[test]
fn a_condition_is_named_by_its_conjuncts_in_any_order() {
    let one = asked(vec![less(0, 5), Conjunct::Null { column: 1, not: true }]).unwrap();
    let other = asked(vec![Conjunct::Null { column: 1, not: true }, less(0, 5)]).unwrap();
    assert_eq!((one.hash, &*one.spelled), (other.hash, &*other.spelled));
    let six = asked(vec![less(0, 6), Conjunct::Null { column: 1, not: true }]).unwrap();
    assert_ne!(one.spelled, six.spelled);
    let bounded = Conjunct::Dynamic { column: 0, threshold: Arc::new(Threshold::new(false)) };
    assert!(asked(vec![less(0, 5), bounded]).is_none(), "a sort's bound");
    let reference = Value::Reference(Binary::new(vec![1]));
    assert!(asked(vec![Conjunct::In { column: 0, values: vec![reference] }]).is_none(), "a reference");
    assert!(asked(Vec::new()).is_none());
    let many: Vec<Value> = (0..20_000).map(|n| Value::Exact(Decimal::new(n, 0))).collect();
    assert!(asked(vec![Conjunct::In { column: 0, values: many }]).is_none(), "spelled too long");
}

/// Verifies: [DESIGN] RULES.md D3859, what is kept. The runs of a group
/// are found by its generation and the condition, joined where they meet,
/// with the order its conjuncts were judged in, counted as hits and misses. Another group, or another condition of the
/// same hash spelled otherwise, is not found.
#[test]
fn runs_kept_are_found_by_group_and_condition() {
    let cache = ConditionCache::new(1 << 20);
    let a = asked(vec![less(0, 5)]).unwrap();
    assert!(cache.kept(1, &a).is_none());
    cache.put(1, &a, (vec![(0, 2048), (2048, 4096), (8192, 10_240)], vec![1, 0]));
    let found = cache.kept(1, &a).unwrap();
    assert_eq!((&*found.runs, &*found.order), (&[(0, 4096), (8192, 10_240)][..], &[1, 0][..]));
    assert!(cache.kept(2, &a).is_none(), "another group");
    let forged = Asked { spelled: "else".into(), hash: a.hash };
    assert!(cache.kept(1, &forged).is_none(), "spelled otherwise");
    cache.put(3, &a, (Vec::new(), Vec::new()));
    assert!(cache.kept(3, &a).is_some_and(|k| k.runs.is_empty()), "a group that kept none");
    let counts = cache.counts();
    assert_eq!((counts.hits, counts.misses), (2, 3));
    assert!(counts.bytes > 0);
    assert_eq!(joined(vec![(0, 5), (5, 9), (12, 14)]), [(0, 9), (12, 14)]);
}

/// Verifies: [DESIGN] RULES.md D3859, its bound. Past it the entry put
/// longest ago and not used since is given up. Off, or bound to nothing,
/// it holds nothing and keeps nothing. Its bound by default is a share of
/// the budget.
#[test]
fn it_holds_no_more_than_its_bound() {
    let a = asked(vec![less(0, 5)]).unwrap();
    let one = super::held_bytes(&Kept { runs: Box::new([(0, 1)]), order: Box::new([]) }, &a.spelled);
    let cache = ConditionCache::new(one * 2);
    cache.put(1, &a, (vec![(0, 1)], Vec::new()));
    cache.put(2, &a, (vec![(0, 1)], Vec::new()));
    assert!(cache.kept(1, &a).is_some(), "used");
    cache.put(3, &a, (vec![(0, 1)], Vec::new()));
    assert!(cache.kept(2, &a).is_none(), "the one not used given up");
    assert!(cache.kept(1, &a).is_some() && cache.kept(3, &a).is_some());
    cache.configure(false, one * 2);
    assert_eq!(cache.counts().bytes, 0);
    cache.put(4, &a, (vec![(0, 1)], Vec::new()));
    assert!(!cache.is_on() && cache.kept(4, &a).is_none(), "off");
    cache.configure(true, 0);
    cache.put(4, &a, (vec![(0, 1)], Vec::new()));
    assert_eq!(cache.counts().bytes, 0, "bound to nothing");
    assert_eq!(bound(BY_BUDGET, 1600), 1600_usize.checked_div(BUDGET_SHARE).unwrap());
    assert_eq!(bound(77, 1600), 77);
}

/// Verifies: [DESIGN] RULES.md D3858, D3859, the budget. What it holds is
/// reserved of the budget a chunk at a time. A reservation the budget
/// refuses takes back what the cache gives, so the statement is granted
/// and the cache shrinks. A cache whose budget has no room keeps nothing.
#[test]
fn it_gives_back_what_a_reservation_is_short_of() {
    let budget = Arc::new(MemoryBudget::new(4 << 20));
    let cache = Arc::new(ConditionCache::new(4 << 20));
    cache.use_budget(Arc::clone(&budget));
    let a = asked(vec![less(0, 5)]).unwrap();
    cache.put(1, &a, (vec![(0, 1)], Vec::new()));
    assert_eq!(budget.reserved(), 1_usize << 20_u32, "a chunk");
    let work = budget.reserve(3 << 20, "work").unwrap();
    let taken = budget.reserve(1 << 20, "more").unwrap();
    assert_eq!(cache.counts().bytes, 0, "given back");
    assert!(cache.kept(1, &a).is_none());
    cache.put(2, &a, (vec![(0, 1)], Vec::new()));
    assert_eq!(cache.counts().bytes, 0, "no room");
    assert_eq!(cache.give_back(1), 0, "nothing to give");
    drop((work, taken));
}
