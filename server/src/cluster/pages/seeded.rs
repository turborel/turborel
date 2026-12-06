//! \[EXTENSION\] A range made new from a backup and the archive (RULES.md
//! D3600). A page node making a range new, with a seed given, restores the
//! newest backup at the seed's location into its store, recovering it
//! through the archive's records to their end, as `turboreld --restore`
//! does. The restore makes the database in place in the store at the
//! seed's own path (`seeding_path`), its space marked until it is whole
//! (RULES.md D3591), so a seed cut short is never taken for the range.
//!
//! A restore replays the backup's and the archive's records and writes
//! records of its own, those its recovery and its last checkpoint log, and
//! the database recovers from that checkpoint through them alone. They are
//! kept in memory, numbered one by one past the archive's last
//! (`Database::restore_kept`), and given to the range's log. The range's
//! group is made with its log beginning just before them (RULES.md D3601),
//! the node claims it, which takes the position before the first, and
//! appends them, each at its own position, and syncs them, which a log
//! node takes of the page node's certificate only as a seed's (RULES.md
//! D3881). The seed's path
//! is then renamed to the range's, and the range is opened as any is,
//! following its log from its checkpoint. A restore whose records are
//! kept records its directory a member's, as the range follows its
//! group's log (RULES.md D3670).
//!
//! A failure before the rename drops the group and removes the seed's
//! path, so the next try begins again. A crash after the group was made
//! and before the rename leaves the group and the seed's path with no
//! range's path, which the next try finds and undoes the same way. A
//! compute node pins a checkpoint before it claims (RULES.md D3604), so no
//! writer claims a range while it is seeded.

use std::path::PathBuf;
use std::sync::Arc;

use turborel::backup::seed::RecoveryTarget;
use turborel::db::Database;
use turborel::db::backup::{RestoreOptions, RestoreReport};
use turborel::diagnostics::Restored;
use turborel::disk::io::FileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel_replication::Lsn;

use super::super::client::LogClient;
use super::{Range, Ranges, range_path};

/// \[EXTENSION\] Where a range made new is seeded from (RULES.md D3600).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeSeed {
    /// The location of the backup target whose newest backup it is
    /// restored from.
    pub backup: String,
    /// The location of the archive whose records past the backup are
    /// replayed, if any.
    pub archive: Option<String>,
    /// Where its recovery stops, as a restore's does (RULES.md D3608).
    pub until: RecoveryTarget,
}

/// \[EXTENSION\] The path a range is seeded at before it is renamed to
/// its own (`range_path`).
pub fn seeding_path(range: u64) -> PathBuf {
    PathBuf::from(format!("/turborel/range{range}.seeding"))
}

/// An error of a seed.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3600: {why}"))
}

impl Ranges {
    /// Readies `range`, which has a seed, to be opened: seeded from `seed`
    /// if no log node holds it, and a seed of it cut short undone, as the
    /// module says. What the restore did, if it was seeded now.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the log nodes do not all answer, its pages are in
    /// the store with no log, or a seed cut short was undone; as the
    /// restore or the log fails.
    pub(super) fn seeded(&self, range: &Range, seed: &RangeSeed) -> Result<Option<RestoreReport>> {
        let n = range.number;
        let statuses = range.client.statuses();
        if statuses.values().any(Result::is_err) {
            return Err(refused(&format!("the log nodes do not all answer, so range {n} is not made yet")));
        }
        let held = statuses.values().any(|s| s.as_ref().is_ok_and(|s| s.known));
        let fs = self.store_fs()?;
        let (pages, staged) = (range_path(n), seeding_path(n));
        if fs.exists(&pages)? {
            if held {
                return Ok(None);
            }
            return Err(refused(&format!(
                "range {n}'s pages are in the store while no log node holds its log, so it is not seeded over them"
            )));
        }
        if held && fs.exists(&staged)? {
            range.client.drop_group()?;
            fs.remove_tree(&staged)?;
            return Err(refused(&format!("range {n}'s seed was cut short, so it was undone and is seeded again")));
        }
        if held {
            // Made by another without a seed, as a range named at another
            // page node may be: it is opened as made.
            return Ok(None);
        }
        self.seed_begins(n, seed)?;
        range.seeding.store(true, std::sync::atomic::Ordering::Release);
        let seeded = seed_range(&fs, range, seed);
        range.seeding.store(false, std::sync::atomic::Ordering::Release);
        seeded.map(Some)
    }
}

/// Seeds `range` in `fs` from `seed`, as the module says. What the
/// restore did.
fn seed_range(fs: &Arc<dyn FileSystem>, range: &Range, seed: &RangeSeed) -> Result<RestoreReport> {
    let staged = seeding_path(range.number);
    if fs.exists(&staged)? {
        fs.remove_tree(&staged)?;
    }
    let options = RestoreOptions {
        dir: staged.clone(),
        location: seed.backup.clone(),
        backup: String::new(),
        archive: seed.archive.clone(),
        target: seed.until.clone(),
        timeline: None,
    };
    let (report, records) = Database::new().restore_kept(fs, &options)?;
    if let Err(e) = logged(&range.client, range.number, &records) {
        // The failure is what is told; the group and the seed's path go,
        // so the next try begins again.
        let _ = range.client.drop_group();
        let _ = fs.remove_tree(&staged);
        return Err(e);
    }
    let pages = range_path(range.number);
    fs.rename(&staged, &pages)?;
    pages.parent().map_or(Ok(()), |parent| fs.sync_dir(parent))?;
    Ok(report)
}

/// Makes range `number`'s group, through `client`, with its log beginning
/// before `records`, claims it and appends them, each at its own position,
/// synced, as a seed and a copy of a range do (RULES.md D3600, D3731).
pub(super) fn logged(client: &LogClient, number: u64, records: &[(Lsn, Vec<u8>)]) -> Result<()> {
    let first = records.first().map(|(at, _)| at.0).ok_or_else(|| refused("the restore wrote no record of its own"))?;
    logged_from(client, number, first, records)
}

/// `logged`'s work, the group's log beginning at position `first`, the
/// first of `records` if there are any. A copy's first checkpoint may need
/// none of the records it wrote, so it gives its log's end and none
/// (RULES.md D3731).
pub(super) fn logged_from(client: &LogClient, number: u64, first: u64, records: &[(Lsn, Vec<u8>)]) -> Result<()> {
    let claim = claimed_first(client, number, first, records)?;
    appended(client, claim, first, records).map(drop)
}

/// Makes range `number`'s group, through `client`, its log beginning just
/// before `first`, and claims it as its first claim, the position before
/// `first`. The claim's epoch and nonce. A claim at another position is
/// refused, as the group's first claim was another's, so the claim is
/// the group's first only if this answers (RULES.md D3601, D4081).
///
/// # Errors
///
/// SQLCODE -910 if `records` are not numbered one by one from `first`,
/// the log nodes do not all answer, or the claim is not the group's
/// first; as the log fails.
pub(super) fn claimed_first(client: &LogClient, number: u64, first: u64, records: &[(Lsn, Vec<u8>)]) -> Result<(u64, u64)> {
    if records.iter().zip(first..).any(|((at, _), n)| at.0 != n) {
        return Err(refused("the restore's own records are not numbered one by one"));
    }
    // The claim takes the position before the first record.
    let base = first.checked_sub(2).ok_or_else(|| refused("the restore's records begin too early for a claim before them"))?;
    if !client.create_at(Lsn(base))? {
        return Err(refused(&format!("the log nodes do not all answer, so range {number} is not made yet")));
    }
    let nonce = turborel_replication::nonce();
    let epoch = client.claim(nonce, ("", ""))?;
    if epoch != base.saturating_add(1) {
        return Err(refused(&format!("the seed's claim took position {epoch}, not {}, before its records", base.saturating_add(1))));
    }
    #[cfg(test)]
    held::wait(number);
    Ok((epoch, nonce))
}

/// Appends `records` under the claim `epoch` of `nonce` through `client`,
/// each at its own position, the first at `first`, and syncs them, as a
/// seed, a copy and a restore in place do theirs (RULES.md D3600, D3731,
/// D3752). The last position taken, or the one before `first` if there
/// are none.
///
/// # Errors
///
/// SQLCODE -910 if a record lands elsewhere than its position; as the log
/// fails.
pub(super) fn appended(client: &LogClient, (epoch, nonce): (u64, u64), first: u64, records: &[(Lsn, Vec<u8>)]) -> Result<u64> {
    if records.iter().zip(first..).any(|((at, _), n)| at.0 != n) {
        return Err(refused("the restore's own records are not numbered one by one"));
    }
    let mut next = first;
    for batch in batches(records, usize::try_from(client.request_bytes()).unwrap_or(usize::MAX)) {
        let bodies: Vec<Vec<u8>> = batch.iter().map(|(_, body)| body.clone()).collect();
        let (view, positions) = client.append((epoch, nonce), &bodies)?;
        if positions.iter().zip(next..).any(|(at, n)| at.0 != n) || positions.len() != bodies.len() {
            return Err(refused("the restore's records were not appended at their own positions"));
        }
        let last = positions.last().copied().unwrap_or(Lsn(next));
        client.sync(last, view)?;
        next = last.0.saturating_add(1);
    }
    Ok(next.saturating_sub(1))
}

/// `records` in runs of about `most` bytes each, CLUSTER.REQUEST_BYTES's,
/// as a node reads them back (RULES.md D3922).
fn batches(records: &[(Lsn, Vec<u8>)], most: usize) -> Vec<&[(Lsn, Vec<u8>)]> {
    let (mut runs, mut start, mut bytes) = (Vec::new(), 0_usize, 0_usize);
    for (at, (_, body)) in records.iter().enumerate() {
        bytes = bytes.saturating_add(body.len());
        if bytes >= most {
            runs.extend(records.get(start..=at));
            (start, bytes) = (at.saturating_add(1), 0);
        }
    }
    runs.extend(records.get(start..).filter(|rest| !rest.is_empty()));
    runs
}

/// What the restore that seeded range `range` did, `done`, as an event
/// tells it (RULES.md D3609).
pub(super) fn restored(range: u64, done: &RestoreReport) -> Restored {
    Restored {
        range,
        backup: done.backup.clone(),
        chosen: done.chosen.why().to_owned(),
        records: done.records,
        last: done.last.0,
        timeline: done.timeline,
        branch: None,
    }
}

/// A seed held after its claim and before its records, as a test holds
/// it to show no writer claims the range meanwhile (RULES.md D3604), or
/// to crash it there (RULES.md D3980).
#[cfg(test)]
pub(crate) mod held {
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use std::time::Duration;

    /// The ranges whose seeds are held.
    static HELD: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
    /// The ranges whose seeds crash once let go.
    static CRASHING: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

    /// Has the seed of `range`, held, end its thread where it stands once
    /// let go, its group claimed and its seed's path in the store, as a
    /// crash of its page node leaves them.
    pub(crate) fn crash(range: u64) {
        CRASHING.lock().unwrap().insert(range);
    }

    /// Whether the seed of `range` is still to crash.
    pub(crate) fn crashing(range: u64) -> bool {
        CRASHING.lock().unwrap().contains(&range)
    }

    /// Holds the seed of `range` until `release`.
    pub(crate) fn hold(range: u64) {
        HELD.lock().unwrap().insert(range);
    }

    /// Lets the seed of `range` go on.
    pub(crate) fn release(range: u64) {
        HELD.lock().unwrap().remove(&range);
    }

    /// Waits while the seed of `range` is held, then crashes it if asked.
    pub(crate) fn wait(range: u64) {
        while HELD.lock().unwrap().contains(&range) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let crashed = CRASHING.lock().unwrap().remove(&range);
        assert!(!crashed, "the seed of range {range} crashed where it was held");
    }
}
