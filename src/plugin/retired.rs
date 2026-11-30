//! \[EXTENSION\] The objects of the extensions a published state drops, by
//! address (RULES.md D169). A registry a database's states share, or the
//! whole process shares, holds an extension's objects weakly, so it finds
//! them while a state holds the extension. A session keeps the last state
//! it took until its next statement, and a job until its next run. So the
//! drop, once published, retires its objects from each such registry at
//! once, whatever older state is still kept.

use std::sync::{Arc, Weak};

use super::Bridged;

/// The addresses of the objects retired.
#[derive(Debug, Default)]
pub struct Retired(Vec<*const ()>);

impl Retired {
    /// Of the objects at `addresses`.
    pub fn of(addresses: impl IntoIterator<Item = *const ()>) -> Retired {
        Retired(addresses.into_iter().collect())
    }

    /// Whether none is retired.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Drops from `held` each entry of an object retired, and each of one
    /// already gone.
    pub fn sweep<T: ?Sized>(&self, held: &mut Vec<Weak<T>>) {
        held.retain(|w| w.strong_count() > 0 && !self.0.iter().any(|&a| std::ptr::addr_eq(a, w.as_ptr())));
    }
}

impl Bridged {
    /// The address of the object, by which a registry holding it weakly
    /// tells it from another.
    pub fn address(&self) -> *const () {
        match self {
            Bridged::Scalar(o) => Arc::as_ptr(o).cast(),
            Bridged::Aggregate(o) => Arc::as_ptr(o).cast(),
            Bridged::Table(o) => Arc::as_ptr(o).cast(),
            Bridged::Procedure(o) => Arc::as_ptr(o).cast(),
            Bridged::Metric(o) => Arc::as_ptr(o).cast(),
            Bridged::Embedding(o) => Arc::as_ptr(o).cast(),
            Bridged::Authenticator(o) => Arc::as_ptr(o).cast(),
            Bridged::Target(o) => Arc::as_ptr(o).cast(),
            Bridged::Partition(o) => Arc::as_ptr(o).cast(),
            Bridged::Ranking(o) => Arc::as_ptr(o).cast(),
            Bridged::Quantizer(o) => Arc::as_ptr(o).cast(),
            Bridged::Collation(o) => Arc::as_ptr(o).cast(),
            Bridged::SystemTable(o) => Arc::as_ptr(o).cast(),
            Bridged::XQuery(o) => Arc::as_ptr(o).cast(),
            Bridged::Credentials(o) => Arc::as_ptr(o).cast(),
            Bridged::Diagnostics(o) => Arc::as_ptr(o).cast(),
            Bridged::Type(o) => std::ptr::from_ref(*o).cast(),
            Bridged::Engine(o) => Arc::as_ptr(o).cast(),
            Bridged::IndexMethod(o) => Arc::as_ptr(o).cast(),
            Bridged::Rule(o) => Arc::as_ptr(o).cast(),
            Bridged::Language(o) => Arc::as_ptr(o).cast(),
        }
    }
}
