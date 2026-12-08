//! \[EXTENSION\] Transactions with branches on other ranges (RULES.md
//! D3771 to D3788). A branch served over its link, a branch prepared and
//! kept, a coordinator's branches committed together, a decision a branch
//! learns from its anchor, rows routed to the ranges their keys go to,
//! reads that reach the other ranges, definitions a branch changes,
//! constraints and sequence generators over the ranges, and what a branch
//! learns of its fellows and a range shows of its transactions over
//! ranges.

mod constrained;
mod decided;
mod defined;
mod fellows;
mod handed;
mod prepared;
mod promoted;
mod reached;
mod rekept;
mod republished;
mod routed;
mod saved;
mod served;
mod spanned;
mod tagged;
mod unlogged;
mod unsynced;
mod unwritten;
