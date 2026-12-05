//! \[EXTENSION\] A space whose commits a local journal acknowledges
//! (RULES.md D3592 to D3595). A sync of one of its files appends the
//! space's names, if they changed since they were last appended, and the
//! file's chunks written since its last record, under the file's syncing
//! turn, so no put moves them meanwhile. It then syncs the journal and
//! returns. A flush settles every file changed, as a sync without a
//! journal does but for the manifest, and puts one manifest naming them
//! all, which covers the journal up to where it ended as the flush began.
//! A record appended after that point is replayed from the journal, and
//! one appended before it holds what the files held then, which the
//! settling found. So the manifest and the journal after it hold every
//! commit acknowledged.
//!
//! A claim replays the records after the point its manifest covers, the
//! names first as they were appended, and each file's cut, chunks and size
//! as they were written, and flushes what it replayed at once. Its writes
//! then need no record again.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::super::Shared;
use super::super::file::StoredFile;
use super::super::journal::{Journal, Names, Record, Write};
use super::super::keys::Origin;
use super::super::manifest::Mark;
use super::super::tree::{CHUNK_BYTES, chunk_size};
use super::Space;
use crate::error::Result;
use crate::sync::lock;

impl Space {
    /// Whether a journal acknowledges its commits.
    pub(crate) fn journaled(&self) -> Result<bool> {
        Ok(lock(&self.journal)?.is_some())
    }

    /// The journal an older claim of space `name` by this file system
    /// holds, if it is the journal `found` names. That claim is fenced,
    /// so it appends no more, and the new claim takes the journal over,
    /// its lock with it (RULES.md D3595).
    pub(super) fn held_journal(shared: &Shared, name: &str, found: Option<&Mark>) -> Result<Option<Arc<Journal>>> {
        let Some(mark) = found else { return Ok(None) };
        let mut journals = lock(&shared.journals)?;
        let Some((journal, fenced)) = journals.get(name) else { return Ok(None) };
        let Some(journal) = journal.upgrade().filter(|j| j.id == mark.id) else {
            journals.remove(name);
            return Ok(None);
        };
        fenced.store(true, std::sync::atomic::Ordering::Release);
        Ok(Some(journal))
    }

    /// Its directories and files, as a record of names holds them.
    fn names(&self) -> Result<Names> {
        let live = self.live()?;
        Ok(Names { next_file: live.next_file, dirs: live.dirs.clone(), files: live.files.iter().map(|(p, f)| (p.clone(), f.id)).collect() })
    }

    /// Appends its names to `journal`, if they changed since they were.
    fn append_names(&self, journal: &Journal) -> Result<()> {
        let names = self.names()?;
        let mut last = lock(&journal.names)?;
        if last.as_ref() == Some(&names) {
            return Ok(());
        }
        journal.append(&Record::Names(names.clone()))?;
        *last = Some(names);
        Ok(())
    }

    /// \[EXTENSION\] Makes `file`'s writes durable through its journal, as
    /// the module says, and whether a journal took them. None did if no
    /// journal acknowledges its commits, and the file is then synced to
    /// the store.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it is fenced, or a chunk cannot be read, or the
    /// journal cannot be written or synced.
    pub(crate) fn journal_sync(&self, shared: &Shared, file: &StoredFile) -> Result<bool> {
        let Some(journal) = lock(&self.journal)?.clone() else { return Ok(false) };
        if self.is_fenced() {
            return Err(self.fenced_error());
        }
        {
            let _turn = lock(&file.syncing)?;
            let (chunks, cut, size, resized) = {
                let mut st = file.state()?;
                (std::mem::take(&mut st.unjournaled), st.cut_since.take(), st.size, st.size != st.journaled_size)
            };
            let appended = self.append_write(shared, &journal, file, (&chunks, cut, size, resized));
            let mut st = file.state()?;
            if let Err(e) = appended {
                // What failed to be appended is appended by the next sync.
                st.unjournaled.extend(chunks);
                let since = st.cut_since;
                st.cut_since = match (cut, since) {
                    (Some(least), Some(other)) => Some(least.min(other)),
                    (least, other) => least.or(other),
                };
                return Err(e);
            }
            st.journaled_size = size;
        }
        journal.sync()?;
        self.wake_if_full(shared, &journal)?;
        Ok(true)
    }

    /// Appends to `journal` the space's names and `file`'s record of the
    /// chunks `chunks` written, cut to `cut` and of `size`, resized since
    /// its last record if `resized`. A file of no change but its names
    /// appends none of its own.
    fn append_write(
        &self,
        shared: &Shared,
        journal: &Journal,
        file: &StoredFile,
        (chunks, cut, size, resized): (&std::collections::BTreeSet<u64>, Option<u64>, u64, bool),
    ) -> Result<()> {
        let mut written = Vec::with_capacity(chunks.len());
        for &chunk in chunks {
            let start = chunk.saturating_mul(chunk_size());
            let len = usize::try_from(size.saturating_sub(start)).unwrap_or(usize::MAX).min(CHUNK_BYTES);
            if len == 0 {
                continue;
            }
            let bytes = file.chunk_turned(shared, chunk)?;
            written.push((chunk, bytes.map_or_else(|| vec![0; len], |b| b.get(..len).unwrap_or_default().to_vec())));
        }
        self.append_names(journal)?;
        if written.is_empty() && cut.is_none() && !resized {
            return Ok(());
        }
        journal.append(&Record::Write(Write { file: file.id, cut, size, chunks: written }))?;
        Ok(())
    }

    /// \[EXTENSION\] Makes its names durable through its journal, as the
    /// sync of a directory of it asks, and whether a journal took them.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it is fenced, or the journal cannot be written or
    /// synced.
    pub(crate) fn journal_names(&self) -> Result<bool> {
        let Some(journal) = lock(&self.journal)?.clone() else { return Ok(false) };
        if self.is_fenced() {
            return Err(self.fenced_error());
        }
        self.append_names(&journal)?;
        journal.sync()?;
        Ok(true)
    }

    /// Asks for a flush once `journal` holds STORAGE.JOURNAL_BYTES past
    /// what the store holds.
    fn wake_if_full(&self, shared: &Shared, journal: &Journal) -> Result<()> {
        let covered = self.live()?.mark.as_ref().map_or(0, |m| m.covered);
        let bound = shared.journal_bound.load(std::sync::atomic::Ordering::Acquire);
        if journal.held(covered) < bound {
            return Ok(());
        }
        let wake = lock(&shared.wake)?.clone();
        if let Some(wake) = wake {
            wake();
        }
        Ok(())
    }

    /// Settles every file of it changed, by `journal`'s flush, and where
    /// the journal ended before, with the versions the manifest naming
    /// them lets the sweep have.
    pub(super) fn settle_all(&self, shared: &Shared, journal: &Journal) -> Result<(u64, Vec<u64>)> {
        let covered = journal.end();
        let files: Vec<Arc<StoredFile>> = self.live()?.files.values().map(Arc::clone).collect();
        let mut versions = Vec::new();
        for file in files {
            let _turn = lock(&file.syncing)?;
            if file.changed()? {
                versions.extend(file.settle_turned(shared, self)?.1);
            }
        }
        Ok((covered, versions))
    }

    /// \[EXTENSION\] Flushes it, if its journal holds a record the store
    /// does not (RULES.md D3592).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it is fenced, or the store cannot be written.
    pub(crate) fn flush(&self, shared: &Shared) -> Result<()> {
        let Some(journal) = lock(&self.journal)?.clone() else { return Ok(()) };
        let covered = self.live()?.mark.as_ref().map_or(0, |m| m.covered);
        if journal.end() <= covered {
            return Ok(());
        }
        self.commit_flushing(shared, Some(&journal), |_, _| ()).map(|_| ())
    }

    /// \[EXTENSION\] Ends its journal, as its database closes (RULES.md
    /// D3595). Every file is settled and a manifest naming no journal put,
    /// so any opener takes the space, and the journal is removed. A sync
    /// after goes to the store. It runs with no other sync of the space
    /// under way, as a close does.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it is fenced, or the store cannot be written, or the
    /// journal cannot be removed.
    pub(crate) fn end_journal(&self, shared: &Shared) -> Result<()> {
        let Some(journal) = lock(&self.journal)?.take() else { return Ok(()) };
        let ended = self.commit_flushing(shared, Some(&journal), |live, _| live.mark = None);
        if let Err(e) = ended {
            // The journal still acknowledges what the store lacks.
            let mut live = self.live()?;
            let durable = Arc::clone(&live.durable);
            live.mark.clone_from(&durable.journal);
            drop(live);
            *lock(&self.journal)? = Some(journal);
            return Err(e);
        }
        Journal::retire(journal)
    }

    /// Replays its journal's records from `from`, if a claim found any to
    /// replay, as the module says.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the journal or the store cannot be read, or the
    /// store written; -916 if a record is damaged.
    pub(super) fn replayed(&self, shared: &Shared, from: Option<u64>) -> Result<()> {
        let (Some(from), Some(journal)) = (from, lock(&self.journal)?.clone()) else { return Ok(()) };
        // The names an older claim appended are the records', not its own.
        *lock(&journal.names)? = None;
        let mut any = false;
        for item in journal.records_from(from) {
            let (_, bytes) = item?;
            any = true;
            match Record::decode(&bytes)? {
                Record::Names(names) => self.apply_names(names)?,
                Record::Write(write) => self.apply_write(shared, &write)?,
            }
        }
        if !any {
            return Ok(());
        }
        self.commit_flushing(shared, Some(&journal), |_, _| ())?;
        let files: Vec<Arc<StoredFile>> = self.live()?.files.values().map(Arc::clone).collect();
        for file in files {
            let mut st = file.state()?;
            st.unjournaled.clear();
            st.cut_since = None;
            st.journaled_size = st.size;
        }
        Ok(())
    }

    /// Makes its directories and files those of `names`, each file of a
    /// number it held kept and each new one made empty.
    fn apply_names(&self, names: Names) -> Result<()> {
        let mut live = self.live()?;
        let by_number: BTreeMap<u64, Arc<StoredFile>> = live.files.values().map(|f| (f.id, Arc::clone(f))).collect();
        let space = self.name.clone();
        live.files = names
            .files
            .into_iter()
            .map(|(path, id)| {
                let file = by_number
                    .get(&id)
                    .map_or_else(|| Arc::new(StoredFile::empty(Arc::new(Origin { space: space.clone(), file: id }), id)), Arc::clone);
                (path, file)
            })
            .collect();
        live.dirs = names.dirs;
        live.next_file = names.next_file;
        Ok(())
    }

    /// Writes `write` to its file, if the space holds it still, putting
    /// its chunks early once they pass the cache's bound.
    fn apply_write(&self, shared: &Shared, write: &Write) -> Result<()> {
        let found = self.live()?.files.values().find(|f| f.id == write.file).map(Arc::clone);
        let Some(file) = found else { return Ok(()) };
        let mut past = false;
        if let Some(least) = write.cut {
            past |= file.set_size(shared, least)?;
        }
        for (chunk, bytes) in &write.chunks {
            past |= file.write_at(shared, bytes, chunk.saturating_mul(chunk_size()))?;
        }
        past |= file.set_size(shared, write.size)?;
        if past {
            let _turn = lock(&file.syncing)?;
            file.put_dirty(shared, self)?;
        }
        Ok(())
    }
}
