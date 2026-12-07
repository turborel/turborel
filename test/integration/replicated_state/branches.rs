//! \[EXTENSION\] Transactions with branches on other ranges (RULES.md
//! D3771 to D3788). A branch served over its link, a branch prepared and
//! kept, a coordinator's branches committed together, a decision a branch
//! learns from its anchor, rows routed to the ranges their keys go to,
//! reads that reach the other ranges, definitions a branch changes, and
//! constraints and sequence generators over the ranges.

mod constrained;
mod decided;
mod defined;
mod handed;
mod prepared;
mod reached;
mod republished;
mod routed;
mod saved;
mod served;
mod spanned;
mod tagged;
mod unsynced;
mod unwritten;
