//! Turborel is a relational database system. Its language is ANSI
//! X3.135-1986, "Database Language SQL" (adopted as FIPS PUB 127), as
//! extended by ISO/IEC 9075:1992 and ISO/IEC 9075:2023. They are one
//! language, and the newer wins where they differ (D32).
//!
//! # Citation convention
//!
//! Many SQL standards and dialects exist, and their clause numbers differ.
//! So every reference to a standard names the document.
//!
//! ```text
//! [X3.135-1986 §8.6 GR2]           ANSI X3.135-1986, clause 8.6, General Rule 2
//! [ISO/IEC 9075:1992 §11.19 SR13]  ISO/IEC 9075:1992, clause 11.19, Syntax Rule 13
//! [ISO/IEC 9075-2:2023 §9.15 SR4e] ISO/IEC 9075-2:2023, clause 9.15, Syntax Rule 4e
//! ```
//!
//! * `F` is a Format (the BNF), `SR` a Syntax Rule, `GR` a General Rule.
//!   Sub-items are written as printed, as in `GR3b vii`. Several rules of
//!   one clause share a bracket, as in `[X3.135-1986 §5.8 GR1, GR2]`.
//! * "SQL-86" in prose means ANSI X3.135-1986, "SQL-92" ISO/IEC 9075:1992
//!   and "SQL:2023" ISO/IEC 9075:2023.
//! * "implementor-defined" or "implementation-defined" beside a citation
//!   means the standard leaves the choice to the implementation. The
//!   comment states the choice made here.
//! * `[EXTENSION]` marks a facility no standard defines. The standards
//!   allow them, since "A conforming implementation may provide additional
//!   facilities" [X3.135-1986 §3.4] [ISO/IEC 9075:1992 §23.3].
//! * `[DESIGN]` marks internals the standards do not govern, such as
//!   storage, plans and optimization. Where an idea comes from the
//!   literature, it is named.
//!
//! The same form is used in error messages, so a user can look a rule up.

pub mod ast;
pub mod backup;
pub mod binder;
pub mod bytes;
pub mod catalog;
pub mod clock;
pub mod db;
pub mod debugger;
pub mod diagnostics;
pub mod disk;
pub mod engine;
pub mod error;
pub mod exec;
pub mod files;
pub mod fulltext;
pub mod functions;
pub mod geometry;
pub mod graph;
pub mod hash;
pub mod index;
pub mod json;
pub mod kernels;
pub mod lexer;
pub mod log;
pub mod logical;
pub mod memory;
mod noted;
pub mod optimizer;
pub mod params;
pub mod parser;
pub mod partition;
pub mod parts;
pub mod pattern;
pub mod physical;
pub mod plugin;
pub mod regex;
pub mod settings;
pub mod span;
pub mod spatial;
pub mod spill;
pub mod spread;
pub mod stats;
pub mod storage;
mod sync;
pub mod system;
pub mod threads;
pub mod txn;
pub mod value;
pub mod vector;
pub mod xml;
pub mod xquery;

/// The manual's chapter on embedding the database (`doc/client/`), whose
/// examples run as its doc tests (RULES.md R-DOC-8).
#[cfg(doctest)]
#[doc = include_str!("../doc/client/06-embedding.md")]
pub struct EmbeddedLibraryChapter;

/// The version of Turborel, every crate of it at once (VERSIONING.md).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The product and its version, as "turborel 0.1.0". A server tells it to
/// its clients, and its programs print it. A release of 0.y.z has no
/// codename (VERSIONING.md).
pub fn product() -> String {
    format!("turborel {VERSION}")
}

#[cfg(test)]
mod version_tests {
    /// Verifies: [DESIGN] VERSIONING.md. The product names its version, with
    /// no codename before 1.0.0.
    #[test]
    fn the_product_names_its_version() {
        assert_eq!(super::VERSION.split('.').next(), Some("0"));
        assert_eq!(super::product(), format!("turborel {}", super::VERSION));
    }
}

/// Repro only: a line to standard error, with the time and the thread's
/// name, when REPRO_TRACE is set.
#[doc(hidden)]
pub fn repro_trace(what: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("REPRO_TRACE").is_some()) {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        eprintln!("REPRO-TRACE {}.{:03} {} {what}", at.as_secs(), at.subsec_millis(), std::thread::current().name().unwrap_or("?"));
    }
}
