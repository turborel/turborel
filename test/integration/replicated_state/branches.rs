//! \[EXTENSION\] Transactions with branches on other ranges (RULES.md
//! D3771 to D3788). A branch served over its link, a branch prepared and
//! kept, a coordinator's branches committed together, a decision a branch
//! learns from its anchor, rows routed to the ranges their keys go to, and
//! reads that reach the other ranges, and definitions a branch changes.

mod decided;
mod defined;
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
