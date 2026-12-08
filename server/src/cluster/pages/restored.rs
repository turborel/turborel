//! \[EXTENSION\] A range restored in place as of a point (RULES.md D3750 to
//! D3754). ALTER RANGE on the range's compute node has the page node
//! keeping the range restore it, by the service request RESTORE. The range
//! keeps its number, its group and its bounds.
//!
//! The compute node has fenced itself already by a claim with no address
//! made of the restore's order, so it appends nothing more and no client
//! is sent to it. The page node claims the range's log by that order, the
//! one claim of a range in use its certificate is taken for
//! (`roles/ordered.rs`), and its database replays the log through the
//! claim. It then decides the restore (`Database::begin_restore_in_place`).
//! It takes the kept checkpoint at or before the point, the records from
//! it to the point and the timeline the range begins, and refuses the
//! restore if the point is not reached or the range's bounds changed
//! since it (RULES.md D3754). Until the intent is put the range is
//! unchanged, and the writer claims it again and goes on.
//!
//! Once decided, the range is let go and taken on again, and its opening
//! finishes the restore, as an opening after a crash does (RULES.md D3752).
//! It claims the log again by the order the intent keeps, appends the
//! restore's mark, puts the space back to the checkpoint, recovers it to
//! the point through the records by a database of its own, begins the
//! timeline and checkpoints, its records kept in memory past the mark, the
//! checkpoint letting none go. It appends them all at their own positions,
//! as a seed's are, so the log reaches the position the checkpoint holds
//! every record before, takes the intent away, and tells the `restored`
//! event. The range then opens as any does, from the new checkpoint, and
//! the pin and the records' object are let go. A crash at any step after
//! the intent leaves it there, and the next opening does all of it again
//! from the intent, after a claim and a mark of its own, so the range is
//! whole as it was or whole as restored, never a mix. While the range is
//! restored, no checkpoint of it is pinned, so neither the writer nor a
//! follower opens it. Each, having stopped before the mark, pins the
//! restored range's checkpoint once the range is open again.
//!
//! Restores are made one at a time, as copies are, and none by a node
//! stepped by hand, whose ranges open only as it is stepped.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use turborel::backup::seed::RecoveryTarget;
use turborel::db::Database;
use turborel::db::backup::CopyReport;
use turborel::diagnostics::Restored;
use turborel::disk::io::FileSystem;
use turborel::disk::store::Descriptor;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::record::marks::restored_mark;
use turborel::threads::JobPolicy;
use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Copied, CopyPoint};

use super::super::client::LogClient;
use super::super::roles::ordered::{UNCHANGED, nonce_of};
use super::seeded::appended;
use super::{PageNode, Range, Ranges, range_path};

/// \[DESIGN\] The most ticks a restore decided waits for its range to
/// open again before it answers, as the opening finishes it.
const OPEN_TICKS: u32 = 3000;

/// An error of a restore in place.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3750: {why}"))
}

/// The point a restore as of `point` is recovered to.
fn target_of(point: &CopyPoint) -> RecoveryTarget {
    match point {
        CopyPoint::End => RecoveryTarget::End,
        CopyPoint::Position(at) => RecoveryTarget::Position(*at),
        CopyPoint::Time(micros) => RecoveryTarget::Time(*micros),
        CopyPoint::Point(name) => RecoveryTarget::Point(name.clone()),
    }
}

/// Refuses a restore of range `range` of `db`, as of the branch
/// `branch`, if a hand-off changed the range's own bounds since, as the
/// records of its bounds logged past the branch tell (RULES.md D3754,
/// D4190).
fn bounds_kept(db: &Database, range: u64, branch: Lsn) -> Result<()> {
    let Some(at) = db.bounds_logged_since(branch)? else { return Ok(()) };
    let msg = format!(
        "[EXTENSION] RULES.md D3754: the bounds of range {range} were changed by a hand-off at position {}, past the point at position {}, so the range is restored as of position {} or later, or not at all",
        at.0, branch.0, at.0
    );
    Err(SqlError::new(Code::Api, msg).with_state(SqlState::RECOVERY_TARGET_NOT_REACHED))
}

impl Ranges {
    /// \[EXTENSION\] The answer to a restore of range `group` in place as of
    /// `point`, as the module says.
    pub(super) fn restore_answer(&self, group: u64, point: &CopyPoint, order: &[u8]) -> Answer {
        match self.restore_range(group, point, order) {
            Ok(made) => Answer::Copied(Copied {
                checkpoint: Lsn(made.checkpoint.0),
                branch: Lsn(made.branch.0),
                records: made.records,
                timeline: made.timeline,
            }),
            Err(e) => Answer::Refused(turborel_replication::service::Refusal::Failed(e.to_string())),
        }
    }

    /// Restores range `group` in place as of `point`, as the module says.
    fn restore_range(&self, group: u64, point: &CopyPoint, order: &[u8]) -> Result<CopyReport> {
        let _one = self.copying.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let range = self.range(group).ok_or_else(|| refused(&format!("this page node keeps no range {group}")))?;
        if self.manual {
            return Err(refused("a page node stepped by hand restores no range"));
        }
        // Refused before the intent, the range is unchanged, which the
        // compute node is told so it serves on (RULES.md D3750).
        let made = self.decided(&range, &target_of(point), order).map_err(|mut e| {
            e.msg.push_str(UNCHANGED);
            e
        })?;
        #[cfg(test)]
        cut::point(group, cut::Step::Decided)?;
        self.open_again(group)?;
        Ok(made)
    }

    /// Fences `range`'s writer and decides its restore as of `target`, as
    /// the module says. A failure leaves the range as it was, and no
    /// longer RESTORING. Once decided it stays RESTORING, as the intent
    /// stands until the range opens again (RULES.md D4101).
    fn decided(&self, range: &Range, target: &RecoveryTarget, order: &[u8]) -> Result<CopyReport> {
        let open = range.open.get().ok_or_else(|| refused(&format!("range {} is not open yet", range.number)))?;
        range.restoring.store(true, Ordering::Release);
        let decided = (|| {
            let fence = self.claimed_by(range, order)?;
            self.replayed_through(range, open)?;
            let check = |branch| bounds_kept(&open.db, range.number, branch);
            open.db.begin_restore_in_place(target, (Lsn(fence), order), &check)
        })();
        if decided.is_err() {
            range.restoring.store(false, Ordering::Release);
        }
        decided
    }

    /// The epoch of `range`'s log claimed by `order`, the claim asked again
    /// for as long as a node waits for the log nodes while it fails, as one
    /// whose view ended before it committed is in doubt. The same order
    /// claims again as surely, as it does when a restore is finished after
    /// a crash (RULES.md D4311).
    fn claimed_by(&self, range: &Range, order: &[u8]) -> Result<u64> {
        let began = Instant::now();
        loop {
            match range.client.claim_ordered(order) {
                Ok(epoch) => return Ok(epoch),
                Err(e) if began.elapsed() > self.config.log_wait => return Err(e),
                Err(_) => std::thread::sleep(self.config.tick),
            }
        }
    }

    /// Takes range `group` on again in place of the one kept, so its
    /// opening finishes the restore decided, and waits for it to open. It
    /// is RESTORING until then (RULES.md D4101).
    fn open_again(&self, group: u64) -> Result<()> {
        let (Some(db), Some(me)) = (self.node.get(), self.me.upgrade()) else {
            return Err(refused("the page node takes on no range, so the restore decided is finished as it starts again"));
        };
        let node = PageNode { ranges: me, hub: None };
        node.renew(db, group)?;
        let began = Instant::now();
        while began.elapsed() < self.config.tick.saturating_mul(OPEN_TICKS) {
            if self.range(group).is_some_and(|r| r.open.get().is_some()) {
                return Ok(());
            }
            std::thread::sleep(self.config.tick);
        }
        Err(refused(&format!("range {group} was restored, and is not open again yet, which its page node goes on trying")))
    }
}

/// Finishes the restore of `range` in `fs` decided, if one is, as the
/// module says, before the range is opened. What it did, as the event
/// `restored` tells it. The range is RESTORING from then until it opens,
/// as its keeper marks it no longer once it does (RULES.md D4101).
///
/// # Errors
///
/// As the log or the store fails, the restore then still decided.
pub(super) fn finish_restore(range: &Range, fs: &Arc<dyn FileSystem>) -> Result<Option<Restored>> {
    let path = range_path(range.number);
    let versions = fs.versions().ok_or_else(|| refused("the store keeps no versions"))?;
    let Some(intent) = versions.restore_intent(&path)? else { return Ok(None) };
    range.restoring.store(true, Ordering::Release);
    finished(range, fs, &path, &intent).map(Some)
}

/// `finish_restore`'s work, the restore `decided` describes.
fn finished(range: &Range, fs: &Arc<dyn FileSystem>, path: &Path, decided: &Descriptor) -> Result<Restored> {
    let n = range.number;
    let client: &LogClient = &range.client;
    // The claim is by the compute node's order, kept in the intent, and of
    // the nonce it makes (RULES.md D3750).
    let epoch = client.claim_ordered(&decided.order)?;
    let nonce = nonce_of(n, &decided.order);
    let mark = restored_mark(decided.branch, decided.wall);
    let at = appended(client, (epoch, nonce), epoch.saturating_add(1), &[(Lsn(epoch.saturating_add(1)), mark)])?;
    #[cfg(test)]
    cut::point(n, cut::Step::Marked)?;
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual)?;
    let (_, records, intent) = db.finish_restore_in_place(fs, path, Lsn(at))?;
    #[cfg(test)]
    cut::point(n, cut::Step::Finished)?;
    appended(client, (epoch, nonce), at.saturating_add(1), &records)?;
    #[cfg(test)]
    cut::point(n, cut::Step::Logged)?;
    let versions = fs.versions().ok_or_else(|| refused("the store keeps no versions"))?;
    versions.end_restore_in_place(path)?;
    #[cfg(test)]
    cut::point(n, cut::Step::Ended)?;
    Ok(Restored {
        range: n,
        backup: String::new(),
        chosen: format!("the checkpoint kept at position {}", intent.checkpoint),
        records: u64::try_from(records.len()).unwrap_or(u64::MAX),
        last: intent.branch,
        timeline: intent.timeline,
        branch: Some(intent.branch),
    })
}

/// A restore in place cut short at a step, as a crash there leaves it, as
/// a test cuts it (RULES.md D3752).
#[cfg(test)]
pub(crate) mod cut {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use turborel::error::{Code, Result, SqlError};

    /// Where a restore is cut short.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Step {
        /// Once its intent was put, before the range was let go.
        Decided,
        /// Once its opening claimed the log and appended the mark.
        Marked,
        /// Once the space was put back, recovered and checkpointed.
        Finished,
        /// Once the log holds its records, before the intent goes.
        Logged,
        /// Once the intent went, before the range opened.
        Ended,
    }

    /// The restores to cut short, by their range.
    static CUTS: Mutex<BTreeMap<u64, Step>> = Mutex::new(BTreeMap::new());

    /// What a restore cut short says.
    const CUT: &str = "cut short as a crash would";

    /// Cuts the next restore of range `range` short at `step`.
    pub(crate) fn at(range: u64, step: Step) {
        CUTS.lock().unwrap().insert(range, step);
    }

    /// Fails as a crash at `step` of the restore of range `range` would,
    /// once, if it is to be cut there.
    pub(super) fn point(range: u64, step: Step) -> Result<()> {
        let mut cuts = CUTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cuts.get(&range) == Some(&step) {
            cuts.remove(&range);
            return Err(SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3752: the restore of range {range} was {CUT}")));
        }
        Ok(())
    }
}
