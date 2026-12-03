//! \[DESIGN\] An engine held by its index, freed once its index is dropped and the
//! last reader lets it go.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::Engine;

/// An engine and whether its index was dropped. When the last reference
/// is let go, a dropped one frees its pages.
pub(crate) struct Held<E: Engine> {
    /// The engine.
    pub(crate) engine: E,
    /// Whether its index was dropped.
    pub(super) discarded: AtomicBool,
}

impl<E: Engine> Held<E> {
    /// `engine`, not dropped.
    pub(crate) fn new(engine: E) -> Arc<Held<E>> {
        Arc::new(Held { engine, discarded: AtomicBool::new(false) })
    }

    /// Whether its index was dropped.
    pub(crate) fn discarded(&self) -> bool {
        self.discarded.load(Ordering::Acquire)
    }
}

impl<E: Engine> Drop for Held<E> {
    fn drop(&mut self) {
        if self.discarded() {
            // The last reader has let it go. A failure leaks pages only,
            // and Drop cannot report it.
            let _ = self.engine.free();
        }
    }
}
