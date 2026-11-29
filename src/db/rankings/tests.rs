//! Unit tests of the rankings registry: one name added once, and a lock a
//! panic poisoned reported (RULES.md R-TEST-2 robustness).

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::*;
use crate::fulltext::rank::{Corpus, InDocument, TermStats};

/// A ranking of one name, weighing nothing.
struct Flat;

impl Ranking for Flat {
    fn name(&self) -> &'static str {
        "FLAT"
    }

    fn weight(&self, _: &Corpus, _: &TermStats, _: &InDocument) -> f64 {
        0.0
    }

    fn bound(&self, _: &Corpus, _: &TermStats) -> f64 {
        0.0
    }
}

/// Verifies: [EXTENSION] RULES.md D87. A ranking is added once, and a
/// second of its name, in any case of the extension's or the registry's,
/// is refused with SQLCODE -910.
#[test]
fn a_ranking_of_a_name_is_added_once() {
    let rankings = SharedRankings::default();
    rankings.add(Arc::new(Flat)).unwrap();
    assert!(rankings.registered("flat").unwrap());
    assert_eq!(rankings.add(Arc::new(Flat)).unwrap_err().code, Code::Api);
    let extension = SharedRankings::default();
    let flat: Arc<dyn Ranking> = Arc::new(Flat);
    extension.add_extension(&flat).unwrap();
    assert_eq!(extension.add(Arc::new(Flat)).unwrap_err().code, Code::Api, "an extension's name is taken");
}

/// Verifies: [DESIGN] RULES.md D27, R-ERR-4. A registry lock that a
/// panic poisoned is reported as SQLCODE -910 by each call that can say
/// so. Regression test. A poisoned lock was used as it was.
#[test]
fn a_poisoned_registry_is_reported() {
    let rankings = SharedRankings::default();
    let shared = Arc::clone(&rankings.0);
    assert!(catch_unwind(AssertUnwindSafe(|| drop((shared.write(), panic_now())))).is_err());
    assert_eq!(rankings.add(Arc::new(Flat)).unwrap_err().code, Code::Api);
    assert_eq!(rankings.registered("FLAT").unwrap_err().code, Code::Api);
    let extension = Arc::clone(&rankings.1);
    assert!(catch_unwind(AssertUnwindSafe(|| drop((extension.write(), panic_now())))).is_err());
    let flat: Arc<dyn Ranking> = Arc::new(Flat);
    assert_eq!(rankings.add_extension(&flat).unwrap_err().code, Code::Api);
}

/// Panics, as a plug-in might while a lock is held.
fn panic_now() {
    panic!("a plug-in panicked");
}
