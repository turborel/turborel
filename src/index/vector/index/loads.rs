//! The loads of a vector index (RULES.md D1565, D1569). A load beside
//! writers inserts its entries in runs, and a whole load runs its engine's
//! passes on a fill's workers. Each keeps a few vectors to spot-check its
//! metric on (R8.3).

use super::Engine;
use super::VectorIndex;
use crate::engine::spread::Spread;
use crate::error::Result;
use crate::index::{ConcurrentLoad, Index, Key, LoadKind, SpreadLoad};
use crate::spill::{Area, WorkAreas};
use crate::storage::RowId;
use crate::sync::lock;
use crate::value::Value;
use crate::vector::metric::spot_check;

/// \[DESIGN\] (RULES.md D1565) A load of its engine's inserts at once,
/// each entry inserted as `load_beside_writers` inserts it, its metric
/// spot-checked on the first vectors to come.
impl<E: Engine> ConcurrentLoad for VectorIndex<E> {
    fn add(&self, (key, row): (Key, RowId)) -> Result<()> {
        kept(&key, &mut *lock(&self.sample)?);
        self.insert(key, row)
    }
    // Runs of `INSERT_RUN` entries, so an engine takes its locks once a run,
    // and the vectors kept to spot-check taken once a part.
    fn add_each(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, added: &mut u64) -> Result<()> {
        let (mut run, mut taken, mut sample) = (Vec::with_capacity(INSERT_RUN), 0_u64, Vec::new());
        for entry in entries {
            let (key, row) = entry?;
            kept(&key, &mut sample);
            if let Some(v) = self.floats(&key)? {
                run.push((v, row));
            }
            taken = taken.saturating_add(1);
            if run.len() >= INSERT_RUN {
                self.engine().insert_run(&run)?;
                run.clear();
                *added = added.saturating_add(std::mem::take(&mut taken));
            }
        }
        self.engine().insert_run(&run)?;
        *added = added.saturating_add(taken);
        let mut kept_all = lock(&self.sample)?;
        let room = SPOT_SAMPLE.saturating_sub(kept_all.len());
        kept_all.extend(sample.into_iter().take(room));
        Ok(())
    }
    fn finish(&self, kind: LoadKind) -> Result<()> {
        self.engine().loaded(kind)?;
        let sample = std::mem::take(&mut *lock(&self.sample)?);
        self.spot_checked(&sample)
    }
    fn train(&self, spread: &dyn Spread) -> Result<()> {
        self.engine().train_built(spread).map(drop)
    }
}

/// \[DESIGN\] (RULES.md D1569) A whole load whose engine's passes run on a
/// fill's workers, the entries taken as `Index::load` takes them.
impl<E: Engine> SpreadLoad for VectorIndex<E> {
    fn load_spread(
        &self,
        kind: LoadKind,
        entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>,
        work: (&WorkAreas, Area),
        spread: &dyn Spread,
    ) -> Result<()> {
        match kind {
            LoadKind::Whole => self.whole(entries, spread),
            LoadKind::BesideWriters => self.load_beside_writers(entries, work),
        }
    }
}

impl<E: Engine> VectorIndex<E> {
    /// The declared properties of a metric not built in checked on
    /// `sample`, the first vectors the index is built of (R8.3). The
    /// built-in metrics' properties are their tests'.
    ///
    /// # Errors
    ///
    /// VEC-0021, SQLCODE -910, if one fails.
    pub(super) fn spot_checked(&self, sample: &[Value]) -> Result<()> {
        if crate::vector::is_built_in(self.measuring.name()) {
            return Ok(());
        }
        let views = sample.iter().map(crate::vector::vector).collect::<Result<Vec<_>>>()?;
        spot_check(&*self.measuring, &views)
    }

    /// Builds it, empty, of `entries`, the vector of each kept to spot-check
    /// its metric on (R8.3), its engine's pieces run by `spread`.
    ///
    /// # Errors
    ///
    /// The entries', the engine's load's and the spot check's.
    pub(super) fn whole(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, spread: &dyn Spread) -> Result<()> {
        let mut sample: Vec<Value> = Vec::new();
        {
            let mut vectors = entries.filter_map(|entry| {
                let read = entry.and_then(|(key, row)| {
                    kept(&key, &mut sample);
                    Ok((self.floats(&key)?, row))
                });
                match read {
                    Ok((Some(v), row)) => Some(Ok((v, row))),
                    Ok((None, _)) => None,
                    Err(error) => Some(Err(error)),
                }
            });
            self.engine().load(&mut vectors, spread)?;
        }
        self.spot_checked(&sample)
    }
}

/// \[DESIGN\] (RULES.md D1565) The entries a worker of a fill inserts as one
/// run. An IVF index's insert beside writers takes its lock for each
/// entry, under a microsecond of appending, and a degree 4 build of
/// 2,000,000 so made spent most of its time waiting on the lock and waking
/// (futex and the scheduler's spin lock as profiled), slower than one
/// thread. A run takes the lock once. A sweep of that build of 2,000,000
/// vectors of 16 dimensions on four threads, at runs of 256, 1,024 and
/// 4,096, found each longer run faster, the last over twice one thread's
/// speed. So 4,096 is kept. A writer beside waits at most one run's
/// appends, about 2 ms, and a run holds its vectors, 4 bytes an element,
/// about 1 MB at 16 dimensions with its placements, small beside the work
/// area.
const INSERT_RUN: usize = 4_096;

/// \[DESIGN\] (RULES.md D3934) How many vectors a build keeps to
/// spot-check its metric on (R8.3). A metric that breaks a declared
/// property on a tenth of the pairs of vectors passes a check of p pairs
/// with odds 0.9^p, which is at most one in twenty from p = 29 on, the
/// rule of three (Hanley and Lippman-Hand, "If nothing goes wrong, is
/// everything all right?", JAMA 1983). Nine vectors make 36 pairs, and
/// eight only 28. The check measures every triple, 729 of nine, so it
/// stays small.
const SPOT_SAMPLE: usize = 9;

/// Keeps the vector of `key` in `sample`, while it holds fewer than
/// `SPOT_SAMPLE`.
pub(super) fn kept(key: &Key, sample: &mut Vec<Value>) {
    if sample.len() < SPOT_SAMPLE
        && let Some(value) = key.0.first().filter(|v| !v.is_null())
    {
        sample.push(value.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::SPOT_SAMPLE;

    /// The odds that a check of the pairs of `n` vectors misses a metric
    /// broken on a tenth of pairs.
    fn missed(n: usize) -> f64 {
        let pairs = n.saturating_mul(n.saturating_sub(1)).checked_div(2).unwrap();
        0.9_f64.powi(i32::try_from(pairs).unwrap())
    }

    /// Verifies: [DESIGN] RULES.md D3934 (R8.3). `SPOT_SAMPLE` is the
    /// fewest vectors whose pairs miss a metric broken on a tenth of them
    /// at most one time in twenty.
    #[test]
    fn the_spot_sample_is_the_fewest_that_find_a_tenth_broken() {
        assert!(missed(SPOT_SAMPLE) <= 0.05_f64, "{}", missed(SPOT_SAMPLE));
        assert!(missed(SPOT_SAMPLE.saturating_sub(1)) > 0.05_f64);
    }
}
