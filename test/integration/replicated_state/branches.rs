//! \[EXTENSION\] Transactions with branches on other ranges (RULES.md
//! D3771 to D3788). A branch served over its link, a branch prepared and
//! kept, a coordinator's branches committed together, a decision a branch
//! learns from its anchor, rows routed to the ranges their keys go to, and
//! reads that reach the other ranges, definitions a branch changes, and
//! what a branch learns of its fellows and a range shows of its
//! transactions over ranges.

mod decided;
mod defined;
mod fellows;
mod prepared;
mod reached;
mod routed;
mod saved;
mod served;
mod spanned;
