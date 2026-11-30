//! [ISO/IEC 9075-2:2023 §4.46, §11.49, §11.50, §15.19 to §15.21] Triggers
//! (Features T200, T211 to T218).
//!
//! Triggers are defined and dropped in `define.rs`. The privileges of an
//! INSTEAD OF trigger are in `instead.rs`. The state changes of a statement
//! are in `changes.rs`, and the triggers they activate are executed in
//! `fire.rs`. Each invocation of a triggered action is in `run.rs`. The
//! INSTEAD OF trigger that takes a change of a view in place of it is in
//! `routed.rs` and `rerouted.rs`.

mod changes;
mod debugged;
mod define;
mod dependents;
mod fire;
mod instead;
mod mutated;
mod named;
mod rerouted;
mod routed;
mod run;

pub(super) use changes::{Event, activates};
pub(super) use fire::Triggered;
pub(super) use named::{named, named_by_values};
pub(super) use rerouted::view_rows;
pub(super) use routed::{Instead, instead_for, updatable};
pub(super) use run::Triggering;
pub(crate) use run::trigger_texts;
