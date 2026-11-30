//! \[EXTENSION\] Extensions from other parties, run as plug-in processes
//! (RULES.md D167-D173).
//!
//! An extension is a directory holding a manifest (`manifest.rs`) and a
//! program. The database starts the program on demand and talks to it
//! over its standard input and output in the plug-in protocol, version 1
//! (`wire.rs`). So a crash or hang of the program never touches the
//! database, and the program may be written in any language. Each object
//! it declares is bridged onto the trait the database already has for its
//! kind (`bridge.rs`), so it is called as a registered plug-in of that
//! kind is. A host plug-in serves the points beneath the database the same
//! way (`hosted.rs`).
//!
//! * `wire.rs` holds frames and messages, `values.rs` the values in them,
//!   and `payload.rs` what each kind's calls carry.
//! * `manifest.rs` checks the manifest that `parser/manifest.rs` reads.
//! * `process.rs` runs one program. `pool.rs` holds the programs of an
//!   extension and makes a call's round trip, bounded by `limits.rs`.
//! * `host.rs` holds what a database gives its extensions, `settings.rs`
//!   tells a program its settings, `package.rs` installs packages, and
//!   `plan.rs` is the plan form optimizer rules rewrite.
//! * `errors.rs` holds the conditions of class 38 a call fails with.
//! * `retired.rs` retires a dropped extension's objects from the
//!   registries that hold them weakly.

pub mod bridge;
pub mod errors;
pub mod host;
pub mod hosted;
pub mod limits;
pub mod manifest;
pub mod package;
pub mod payload;
pub mod plan;
pub mod pool;
mod process;
pub mod retired;
pub mod settings;
pub mod values;
pub mod wire;

pub use bridge::{Bridged, Installed};
pub use host::Host;
pub use limits::{Directories, Limits};
pub use manifest::{Declared, Manifest, ObjectKind};
pub use pool::{Pool, PoolInfo};

/// \[DESIGN\] The name of the manifest file in a plug-in's directory.
pub const MANIFEST_FILE: &str = "turborel-plugin.manifest";

/// \[DESIGN\] The version of the plug-in protocol and of the manifest's
/// format (VERSIONING.md). Both start at 1.
pub const PROTOCOL: u32 = 1;
