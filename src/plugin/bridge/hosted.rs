//! \[EXTENSION\] The host kinds' bridges (RULES.md D229, D246 to D254,
//! D283). Each host object is served over its `HostLink` as the trait of
//! its point. A failed call stops the node (`plugin::hosted`). So a bridge
//! that must answer, such as a checksum or the time, answers what does no
//! harm after it.

pub mod eviction;
pub mod files;
pub mod page;
pub mod spill;
pub mod store;
pub mod time;
pub mod trust;
