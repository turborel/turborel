//! The simulator's one source of chance, the test support's generator
//! (`rng.rs`), so a run is the same each time its seed is given.

pub(super) use crate::rng::GAMMA;
pub use crate::rng::{PER_MILLE, Rng};
