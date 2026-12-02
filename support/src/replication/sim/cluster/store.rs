//! The store the page service keeps its shards in, in a run of many
//! groups, in its fault mode (RULES.md D1544, D1883). At a change the seed
//! picks, a put finished, the store dies as a process does: that change
//! and every call after fail, and nothing it was given is kept. Some
//! moments later a new process opens it, holding what was finished
//! before. For a while at random it fails its reads, as a store out of
//! reach does.

use std::sync::Arc;

use turborel::backup::{BackupTarget, MemoryTarget};

use super::super::Rng;

/// The most bytes read of an object at a time.
const READ_BYTES: u32 = 1 << 16;

/// The store, its faults drawn from its own generator.
pub(super) struct SimStore {
    inner: Arc<MemoryTarget>,
    rng: Rng,
    /// Per mille of changes at which it dies.
    death: u32,
    /// The most moments it stays dead, or fails reads.
    down: u64,
    dead_until: u64,
    failing_until: u64,
    now: u64,
    /// Deaths.
    pub(super) deaths: u64,
    /// Changes kept.
    pub(super) changes: u64,
}

impl SimStore {
    /// A store dying at `death` per mille of its changes, down up to
    /// `down` moments each time.
    pub(super) fn new(rng: Rng, death: u32, down: u64) -> SimStore {
        let inner = Arc::new(MemoryTarget::new("memory:cluster"));
        SimStore { inner, rng, death, down, dead_until: 0, failing_until: 0, now: 0, deaths: 0, changes: 0 }
    }

    /// Moves to moment `now`. While `faulty`, reads begin to fail now and
    /// then.
    pub(super) fn moment(&mut self, now: u64, faulty: bool) {
        self.now = now;
        if faulty && self.failing_until <= now && self.rng.chance(self.death) {
            self.failing_until = now + self.rng.between(1, self.down);
        }
        if !faulty {
            self.dead_until = self.dead_until.min(now);
            self.failing_until = self.failing_until.min(now);
        }
    }

    /// Whether it is dead.
    fn dead(&self) -> bool {
        self.dead_until > self.now
    }

    /// Puts `bytes` as object `name`. It may die at the change.
    ///
    /// # Errors
    ///
    /// The store is dead, or died now.
    pub(super) fn put(&mut self, name: &str, bytes: &[u8], faulty: bool) -> Result<(), String> {
        if self.dead() {
            return Err("the store is dead".to_owned());
        }
        let upload = self.inner.begin(name).map_err(|e| e.to_string())?;
        self.inner.write(upload, bytes).map_err(|e| e.to_string())?;
        if faulty && self.rng.chance(self.death) {
            self.inner.abandon(upload).map_err(|e| e.to_string())?;
            self.dead_until = self.now + self.rng.between(1, self.down);
            self.deaths += 1;
            return Err("the store died at the change".to_owned());
        }
        self.inner.finish(upload).map_err(|e| e.to_string())?;
        self.changes += 1;
        Ok(())
    }

    /// The newest object under `prefix`, by name, and its bytes, if any.
    ///
    /// # Errors
    ///
    /// The store is dead or fails its reads.
    pub(super) fn newest(&mut self, prefix: &str) -> Result<Option<(String, Vec<u8>)>, String> {
        if self.dead() || self.failing_until > self.now {
            return Err("the store cannot be read".to_owned());
        }
        let Some(name) = self.inner.list(prefix).map_err(|e| e.to_string())?.into_iter().max() else { return Ok(None) };
        let mut bytes = Vec::new();
        loop {
            let read = self.inner.read(&name, u64::try_from(bytes.len()).unwrap(), READ_BYTES).map_err(|e| e.to_string())?;
            if read.is_empty() {
                return Ok(Some((name, bytes)));
            }
            bytes.extend(read);
        }
    }
}
