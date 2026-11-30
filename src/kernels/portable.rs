//! \[DESIGN\] The portable bodies of every kernel (RULES.md D354). They are
//! plain loops the compiler vectorizes for the target it builds for, with
//! no instruction of one machine's named. Each is the default of its
//! `Kernels` method and the reference its contract tests compare with.

pub mod alp;
pub mod bloom;
pub mod boundaries;
pub mod crc;
pub mod distance;
pub mod find;
pub mod gather;
pub mod hash;
pub mod normal;
pub mod select;
pub mod skip;
pub mod sum;
pub mod unpack;
