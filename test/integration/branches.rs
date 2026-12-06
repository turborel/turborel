//! \[EXTENSION\] Transactions with branches on other ranges (RULES.md
//! D3770 to D3799). A branch served over its link, a branch prepared and
//! kept, a coordinator's branches committed together, rows routed to the
//! ranges their keys go to, and reads that reach the other ranges.

mod prepared;
mod reached;
mod routed;
mod saved;
mod served;
mod spanned;
