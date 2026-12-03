//! \[DESIGN\] A fill of a method whose adds may run at once (RULES.md
//! D1565). The fill runs as many runs as its degree, each on a thread of
//! its own. A run takes the next part not taken, by one atomic step, as a
//! morsel is taken (RULES.md D290), and adds each entry of it to the index
//! (`ConcurrentLoad::add_each`), beside the other runs adding theirs, until no
//! part is left. So the parts even out among the threads, and the adds,
//! most of such a build, are on every thread. The thread filling the index
//! then ends the load (`ConcurrentLoad::finish`). A load beside writers,
//! as CREATE INDEX makes, then trains what its method trains once it holds
//! enough entries, its passes run by the fill's workers (`fill/spread.rs`),
//! before the index's definition is logged. So an index built on a table
//! that holds enough rows is logged trained, and every copy holds it so
//! before any write (RULES.md D1565, D1580, D1584).
//!
//! Nothing is held, so the work area is not drawn on. A part that fails
//! stops every run past it, and the error raised is that of the first part
//! to fail, as of a sorted fill (`fill/sorted.rs`). The index is then
//! taken out as any failed build is (RULES.md D41).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::State;
use super::parts::Parts;
use super::sorted::Failed;
use super::spread::Workers;
use crate::error::{Code, Result, SqlError};
use crate::exec::{Morsels, Work};
use crate::index::{ConcurrentLoad, Index, LoadKind};

/// The parts a fill's runs share: the next one to take, and the first that
/// failed.
#[derive(Default)]
struct Shared {
    next: AtomicUsize,
    failed: Failed,
}

/// The error of a method that gave no concurrent load to fill by.
fn not_concurrent() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] an index filled by its concurrent load gives none")
}

/// Fills `index`, whose load of `kind` takes adds at once, of `parts` on up
/// to `degree` threads. It gives the entries it added.
///
/// # Errors
///
/// The first part's to fail, then the index's as its load ends and trains.
pub(super) fn fill(st: &State, (index, parts): (&Arc<dyn Index>, &Arc<Parts>), (degree, kind): (usize, LoadKind)) -> Result<u64> {
    let load = index.concurrent_load(kind).ok_or_else(not_concurrent)?;
    let shared = Arc::new(Shared::default());
    let work: Work<u64> = {
        let (index, parts, shared) = (Arc::clone(index), Arc::clone(parts), Arc::clone(&shared));
        Box::new(move |_| Ok(run(index.concurrent_load(kind).ok_or_else(not_concurrent)?, &parts, &shared)))
    };
    let mut entries = 0_u64;
    for done in Morsels::stopped(st, parts.stop.clone(), (degree, degree), work, None) {
        let added = done.map_err(|e| shared.failed.first().unwrap_or(e))?;
        entries = entries.saturating_add(added);
    }
    if let Some(e) = shared.failed.first() {
        return Err(e);
    }
    parts.checked()?;
    load.finish(kind)?;
    if kind == LoadKind::BesideWriters {
        load.train(&Workers { st, stop: parts.stop.clone(), degree })?;
    }
    Ok(entries)
}

/// One run: each entry of each part it takes added to the index. It gives
/// the entries it added. A part's failure is noted in `shared`, and ends
/// the run.
fn run(load: &dyn ConcurrentLoad, parts: &Parts, shared: &Shared) -> u64 {
    let mut added = 0_u64;
    loop {
        let n = shared.next.fetch_add(1, Ordering::AcqRel);
        if n >= parts.len() {
            return added;
        }
        // A part past one that failed is not read on.
        let mut entries = parts.entries(n).take_while(|_| !shared.failed.past(n));
        if let Err(e) = load.add_each(&mut entries, &mut added) {
            shared.failed.fail(n, e);
            return added;
        }
        if shared.failed.past(n) {
            return added;
        }
    }
}
