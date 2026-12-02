//! \[DESIGN\] A file log's segments begun, sealed and synced, and a failed
//! sync kept (RULES.md D25, D30), as the parent module tells.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use super::{FileLog, LAST_SEGMENT, Segment, add, lsn, segment_file, segment_name, spent, split};
use crate::diagnostics::Event;
use crate::disk::block::{BlockFile, BlockId};
use crate::disk::io::Durability;
use crate::error::{Result, SqlError};
use crate::log::Lsn;
use crate::sync::lock_builtin;

impl FileLog {
    /// Writes in `hash` and `pipeline` from now on. If they are not those of
    /// now, a segment in them is begun before the next record appended.
    pub(super) fn formats_from_now(&self, hash: Arc<dyn crate::hash::HashFunction>, pipeline: crate::disk::encoding::Pipeline) {
        let changed = {
            let mut formats = lock_builtin(&self.formats);
            let changed = formats.0.key_name() != hash.key_name() || formats.1.ids() != pipeline.ids();
            *formats = (hash, pipeline);
            changed
        };
        if changed {
            self.rotate_asked.store(true, Ordering::Release);
        }
    }

    /// Writes `count` records of `bytes` bytes to the active segment with
    /// `write`. It returns the segment's number and what `write` returned. A
    /// segment that cannot be begun leaves this one growing past its size.
    /// The records are appended either way, a failure is told, and a failed
    /// seal is kept to fail the next sync.
    pub(super) fn on_active<T>(&self, write: impl FnOnce(&BlockFile) -> Result<T>, count: usize, bytes: usize) -> Result<(u64, T)> {
        if self.rotate_asked.load(Ordering::Acquire) {
            self.rotate_for_formats();
        }
        let segment = self.take_active();
        if let Err(spent) = self.room_left(&segment) {
            segment.finished();
            return Err(spent);
        }
        let written = write(&segment.blocks);
        segment.finished();
        let written = written?;
        add(&self.counters.appends, u64::try_from(count).unwrap_or(u64::MAX));
        add(&self.counters.appended_bytes, u64::try_from(bytes).unwrap_or(u64::MAX));
        if segment.blocks.end().0 >= self.options.segment_size {
            self.rotate(&segment);
        }
        Ok((segment.number, written))
    }

    /// Fails once `active`, taken by an append, is the last segment a
    /// position holds and full, as no segment can be begun after it
    /// (RULES.md D1628). Appends racing past this look are held by the
    /// segment's block limit (`segment_blocks`). It takes no lock, so an
    /// append pays one comparison for it.
    fn room_left(&self, active: &Segment) -> Result<()> {
        if active.number >= LAST_SEGMENT && active.blocks.end().0 >= self.options.segment_size {
            return Err(spent(&self.dir));
        }
        Ok(())
    }

    /// Appends `records`, in order, and returns their positions. As many as
    /// the active segment has room for go in one write
    /// (`BlockFile::append_each`), at least one, then the rest. So a run
    /// grows a segment past its size no more than one record does. A run
    /// written whole, as a transaction's at its commit nearly always is,
    /// gives back its blocks' ids made positions, with no second vector.
    pub(super) fn append_records<'r>(&self, records: impl ExactSizeIterator<Item = &'r [u8]> + Clone) -> Result<Vec<Lsn>> {
        let mut lsns = Vec::new();
        let mut rest = records;
        while rest.len() > 0 {
            let fit = self.fitting(rest.clone());
            let now = rest.clone().take(fit);
            let bytes = now.clone().map(<[u8]>::len).sum();
            let (number, ids) = self.on_active(|blocks| blocks.append_each(now), fit, bytes)?;
            let positions = ids.into_iter().map(|id| lsn(number, id));
            if lsns.is_empty() && fit >= rest.len() {
                return Ok(positions.collect());
            }
            lsns.extend(positions);
            for _ in 0..fit {
                rest.next();
            }
        }
        Ok(lsns)
    }

    /// How many of `records`, at least one, the active segment has room
    /// for, by their lengths.
    fn fitting<'r>(&self, records: impl Iterator<Item = &'r [u8]>) -> usize {
        let end = self.active.read().unwrap_or_else(PoisonError::into_inner).blocks.end().0;
        let mut room = self.options.segment_size.saturating_sub(end);
        let fit = records
            .take_while(|record| {
                let len = u64::try_from(record.len()).unwrap_or(u64::MAX);
                room.checked_sub(len).map(|left| room = left).is_some()
            })
            .count();
        fit.max(1)
    }

    /// Begins the segment after `full`, if `full` is still the current one
    /// and no other thread is beginning one. Then it seals `full`. A segment
    /// that cannot be begun is told, once until one is. A seal that fails is
    /// kept, and told, by `failed`. It returns whether a segment was begun.
    pub(super) fn rotate(&self, full: &Arc<Segment>) -> bool {
        if self.rotating.swap(true, Ordering::AcqRel) {
            return false;
        }
        let current = Arc::ptr_eq(&self.active.read().unwrap_or_else(PoisonError::into_inner), full);
        let begun = if current { self.begin_after(full) } else { Ok(()) };
        self.rotating.store(false, Ordering::Release);
        if let Err(e) = begun {
            self.tell_unbegun(&e, full);
            return false;
        }
        self.told.store(false, Ordering::Release);
        if current {
            // Its failure fails every later sync, so nothing more is done here.
            drop(self.seal(full));
        }
        current
    }

    /// Begins a segment in the formats set (`Log::set_formats`), before the
    /// record appended next. It is asked again at the next append while none
    /// is begun, because another thread was beginning one, or none could be.
    pub(super) fn rotate_for_formats(&self) {
        let current = Arc::clone(&self.active.read().unwrap_or_else(PoisonError::into_inner));
        if self.rotate(&current) {
            self.rotate_asked.store(false, Ordering::Release);
        }
    }

    /// Tells the failure `e` to begin the segment after `full`, once until
    /// one is begun.
    fn tell_unbegun(&self, e: &SqlError, full: &Segment) {
        if !self.told.swap(true, Ordering::AcqRel) {
            let why = format!(
                "[DESIGN] the log in {} could not begin a segment after segment {}, which grows past its size: {}",
                self.dir.display(),
                full.number,
                e.msg
            );
            self.events.event(&Event::Failed(SqlError::new(e.code, why)));
        }
    }

    /// Fails if a sync of the log failed before. That sync may have lost what
    /// it was to make durable, and a sync tried again may succeed without it.
    ///
    /// # Errors
    ///
    /// The failure kept, as SQLCODE -915 or its own.
    pub(super) fn healthy(&self) -> Result<()> {
        let Some(e) = lock_builtin(&self.failure).clone() else { return Ok(()) };
        Err(SqlError::new(
            e.code,
            format!(
                "[DESIGN] a sync of the log in {} failed, so it syncs nothing more until it is opened again: {}",
                self.dir.display(),
                e.msg
            ),
        ))
    }

    /// Keeps `e`, the failure of a sync of `what` (segment N, or the
    /// directory), if it is the first, and tells it. It returns `e`.
    fn failed(&self, e: SqlError, what: &str) -> SqlError {
        let mut failure = lock_builtin(&self.failure);
        if failure.is_none() {
            *failure = Some(e.clone());
            drop(failure);
            let why = format!(
                "[DESIGN] the log in {} could not sync {what}, so every later sync of it fails, and the database takes no change until it is opened again: {}",
                self.dir.display(),
                e.msg
            );
            self.events.event(&Event::Failed(SqlError::new(e.code, why)));
        }
        e
    }

    /// Creates the segment after `full` and makes it current. None is begun
    /// past `LAST_SEGMENT` (RULES.md D1628).
    fn begin_after(&self, full: &Segment) -> Result<()> {
        let number = full.number.checked_add(1).filter(|n| *n <= LAST_SEGMENT).ok_or_else(|| spent(&self.dir))?;
        let path = self.dir.join(segment_name(number));
        // A file here was left half made by a rotation that failed, and holds no record.
        if self.fs.exists(&path)? {
            self.fs.remove(&path)?;
        }
        let durability = self.durability();
        let formats = lock_builtin(&self.formats).clone();
        let blocks = segment_file(&*self.fs, &path, formats, (&self.options, durability))?;
        // Its entry is made but not synced. The first sync that syncs syncs it.
        if durability == Durability::None {
            self.entries_unsynced.store(true, Ordering::Release);
        }
        let next = Segment::new(number, blocks);
        lock_builtin(&self.segments).insert(number, Arc::clone(&next));
        *self.active.write().map_err(crate::sync::poisoned)? = next;
        add(&self.counters.rotations, 1);
        Ok(())
    }

    /// Seals `segment`, which is no longer current. It waits for its appends,
    /// and syncs it as the log's durability says now. One sealed while that
    /// was `None` is synced by the first seal after it is not.
    pub(super) fn seal(&self, segment: &Segment) -> Result<()> {
        if segment.settled() {
            return Ok(());
        }
        // [DESIGN] One sealed while the log syncs nothing was drained and cut
        // as it was sealed, and is asked no sync now. So it is left as it is
        // until the log syncs again.
        if segment.sealed.load(Ordering::Acquire) && self.durability() == Durability::None {
            return Ok(());
        }
        self.healthy()?;
        segment.drain();
        // The records it holds in memory are written, whatever the log
        // syncs (RULES.md D921).
        self.written(segment).map_err(|e| self.failed(e, &format!("segment {}", segment.number)))?;
        // Its zeros filled ahead go before the sync, which then makes its
        // size the end of its records durably (`known_through`).
        segment.blocks.trim().map_err(|e| self.failed(e, &format!("segment {}", segment.number)))?;
        let durability = self.durability();
        // A log syncing nothing asks for no sync, and claims nothing durable.
        if durability != Durability::None {
            segment.blocks.sync(durability).map_err(|e| self.failed(e, &format!("segment {}", segment.number)))?;
            segment.durable_end.fetch_max(segment.blocks.end().0, Ordering::AcqRel);
        }
        segment.sealed.store(true, Ordering::Release);
        Ok(())
    }

    /// Writes to its file the records the current segment holds in memory
    /// (`Log::write_buffered`, RULES.md D921). A segment before it wrote its
    /// own as it was sealed.
    pub(super) fn write_held(&self) -> Result<()> {
        let active = Arc::clone(&*self.active.read().map_err(crate::sync::poisoned)?);
        self.written(&active)
    }

    /// Has `segment` write the records it holds in memory, if the log buffers
    /// any. It asks by a sync that syncs nothing, which the buffer takes as
    /// the asking and passes to no file (`buffered.rs`).
    fn written(&self, segment: &Segment) -> Result<()> {
        if self.options.buffer == 0 {
            return Ok(());
        }
        segment.blocks.sync(Durability::None)
    }

    /// Syncs the directory, and the one it is in, if a segment's entry in it
    /// may not be durable, as one made while the log synced nothing. A
    /// failure fails every later sync, as a segment's does. `number` is the
    /// segment synced after it, for the message.
    pub(super) fn sync_entries(&self, number: u64) -> Result<()> {
        // The flag is taken before the sync, so an entry made during it asks again.
        if !self.entries_unsynced.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        let parent = self.dir.parent().filter(|p| !p.as_os_str().is_empty());
        let synced = self.fs.sync_dir(&self.dir).and_then(|()| parent.map_or(Ok(()), |p| self.fs.sync_dir(p)));
        synced.map_err(|e| {
            self.entries_unsynced.store(true, Ordering::Release);
            self.failed(e, &format!("its directory before segment {number}"))
        })
    }

    /// Makes block `id` of `segment` durable as `durability`, not `None`,
    /// says, grouping with other syncs. If one is running, it waits for it
    /// and checks again. Otherwise it syncs for everyone, through the blocks
    /// published when the sync began. It returns the end of the segment's
    /// blocks durable then, past `id`, as the group's sync may reach further.
    pub(super) fn sync_through(&self, segment: &Segment, id: BlockId, durability: Durability) -> Result<BlockId> {
        let reached = || BlockId(segment.durable_end.load(Ordering::Acquire));
        if id < reached() {
            return Ok(reached());
        }
        add(&self.counters.sync_requests, 1);
        let mut syncing = lock_builtin(&self.syncing);
        loop {
            if id < reached() {
                return Ok(reached());
            }
            // If the group's sync failed, none is tried again.
            self.healthy()?;
            if !*syncing {
                break;
            }
            syncing = self.synced.wait(syncing).map_err(crate::sync::poisoned)?;
        }
        *syncing = true;
        drop(syncing);
        let end = segment.blocks.end();
        let synced = segment.blocks.sync(durability).map_err(|e| self.failed(e, &format!("segment {}", segment.number)));
        if synced.is_ok() {
            segment.durable_end.fetch_max(end.0, Ordering::AcqRel);
            add(&self.counters.syncs, 1);
        }
        *lock_builtin(&self.syncing) = false;
        self.synced.notify_all();
        synced.map(|()| reached())
    }
}

/// \[DESIGN\] The bytes from position `from` to position `to` of a log
/// whose segments are begun past `size` bytes (RULES.md D1231). They are the
/// rest of `from`'s segment, every segment between, and `to`'s part of its
/// own, each segment taken as `size` long. A segment ends a record past its
/// size, or further when its successor could not be begun. So this is a
/// near count, and takes no lock. It is none if `to` comes first.
pub(super) fn distance(from: Lsn, to: Lsn, size: u64) -> u64 {
    if to <= from {
        return 0;
    }
    let ((first, start), (last, end)) = (split(from), split(to));
    last.saturating_sub(first).saturating_mul(size).saturating_add(end.0).saturating_sub(start.0)
}

// Unit tests of the distance between positions (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::distance;
    use crate::disk::block::BlockId;
    use crate::log::file::lsn;

    /// Verifies: [DESIGN] RULES.md D1231. The bytes between two places of the
    /// file log are their offsets' difference within a segment. Across
    /// segments each segment between them counts as the segment size.
    #[test]
    fn a_distance_across_segments_takes_each_as_the_segment_size() {
        let size = 4096;
        assert_eq!(distance(lsn(3, BlockId(100)), lsn(3, BlockId(900)), size), 800, "within a segment");
        assert_eq!(distance(lsn(3, BlockId(4000)), lsn(4, BlockId(64)), size), 160, "over one boundary");
        assert_eq!(distance(lsn(3, BlockId(100)), lsn(6, BlockId(50)), size), 3 * 4096 - 50, "over three");
        assert_eq!(distance(lsn(6, BlockId(50)), lsn(3, BlockId(100)), size), 0, "none backwards");
        assert_eq!(distance(lsn(3, BlockId(900)), lsn(4, BlockId(950)), size), 4096 + 50, "a later offset in a later segment");
    }
}
