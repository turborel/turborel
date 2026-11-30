//! Unit tests of a kept leaf's plan as a run of it fails (RULES.md
//! R-TEST-2 robustness).

use super::*;
use crate::catalog::MemoryCatalog;

/// Verifies: [DESIGN] RULES.md D408, D414. A leaf learning its plan that
/// fails to be filled with its values keeps learning. Regression test. It
/// was left varying for good, so it never learned its plan again.
#[test]
fn a_leaf_that_fails_to_be_filled_keeps_learning() {
    let st = State::with_builtins(Box::new(MemoryCatalog::default()));
    let slot = Expr::Dynamic(Slot { index: 0, data_type: DataType::Boolean, at: 0 });
    let slotted = LogicalPlan::Values { rows: vec![vec![slot]], types: vec![DataType::Boolean] };
    let leaf = LeafPlan { slotted, kept: Mutex::new(Physical::Learning(Learning::default())) };
    assert!(leaf.physical(&st, &[]).is_err(), "no value for its slot");
    assert!(matches!(*lock(&leaf.kept).unwrap(), Physical::Learning(_)), "{:?}", leaf.kept);
}
