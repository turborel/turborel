//! \[EXTENSION\] The store a compute node's database is on (RULES.md
//! D3107). It is the page nodes' objects of the range as of the manifest
//! of the checkpoint the node pinned, under the node's own objects in
//! memory. A read takes the node's own object if it has one, and else asks
//! a page node for it, so a page is read as the database first needs it
//! and is then in the store's cache. What the node writes is its own.
//!
//! The page nodes go on writing the range's space, but the node sees none
//! of it: a list leaves out every manifest and checkpoint after the one
//! pinned, so the node's claim of the space puts the manifest after it,
//! its own (RULES.md D1534). No object of the page nodes' is changed or
//! removed by it, as a sweep's removal of one is let be.
//!
//! A copy of the range whose directory is a range's, `range` and a number
//! beside its own, is made by the page node keeping the range, by the
//! service request COPY, so it lasts as a range of its own (RULES.md
//! D3730). Any other copy is refused, as it would be made in the node's
//! memory (RULES.md D3550). The store keeps none of the range's history,
//! so the node counts none (RULES.md D3736).
//!
//! The range restored in place is asked of the page node keeping it by
//! RESTORE (RULES.md D3750). The node then pins the restored range's
//! checkpoint and opens its database again over a store of it (`again`),
//! as the checkpoint this one pinned is of a range that no longer is.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use turborel::backup::seed::RecoveryTarget;
use turborel::backup::{BackupTarget, MemoryTarget};
use turborel::db::backup::CopyReport;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::Lsn;
use turborel_replication::service::{Answer, CopyPoint, Refusal, Request};

use super::clock::{Clock, passed, wall};
use super::pages::range_path;
use crate::replication::{Ask, LinkSeen};

/// \[EXTENSION\] A compute node's store over the page nodes.
pub struct PagesTarget {
    range: u64,
    pages: Vec<Arc<dyn Ask>>,
    /// The page node it last had an answer from.
    at: AtomicUsize,
    /// The manifest of the checkpoint pinned.
    pinned: u64,
    own: MemoryTarget,
    /// How long a read asks the page nodes again, and how often.
    wait: (Duration, Duration),
    /// The time it waits by.
    clock: Arc<dyn Clock>,
}

/// An error of the page nodes' answers.
fn failed(why: &str) -> SqlError {
    SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3107: {why}"))
}

/// Whether object `name`, of a space, is a manifest or checkpoint after
/// manifest `pinned`.
fn after(name: &str, pinned: u64) -> bool {
    let mut parts = name.rsplit('/');
    let (Some(last), Some(marker)) = (parts.next(), parts.next()) else { return false };
    let seq = match marker {
        "-m" => u64::from_str_radix(last, 16).ok(),
        "-k" => last.split_once('.').and_then(|(_, seq)| u64::from_str_radix(seq, 16).ok()),
        _ => None,
    };
    seq.is_some_and(|seq| seq > pinned)
}

impl PagesTarget {
    /// \[EXTENSION\] The store of `range` over the page nodes `pages`, as
    /// of manifest `pinned`, a read asking them again for up to `wait.0`
    /// every `wait.1` while none answers.
    pub fn new(range: u64, pages: Vec<Arc<dyn Ask>>, pinned: u64, wait: (Duration, Duration)) -> PagesTarget {
        let own = MemoryTarget::new(&format!("pages:{range}"));
        PagesTarget { range, pages, at: AtomicUsize::new(0), pinned, own, wait, clock: wall() }
    }

    /// \[EXTENSION\] A store like it, of the same page nodes and waits, as
    /// of manifest `pinned`, as a node pins the range's checkpoint again
    /// once it was restored in place (RULES.md D3753).
    #[must_use]
    pub fn again(&self, pinned: u64) -> PagesTarget {
        let own = MemoryTarget::new(&format!("pages:{}", self.range));
        let (range, pages, wait, clock) = (self.range, self.pages.clone(), self.wait, Arc::clone(&self.clock));
        PagesTarget { range, pages, at: AtomicUsize::new(0), pinned, own, wait, clock }
    }

    /// \[EXTENSION\] The page nodes it asks.
    pub fn pages(&self) -> &[Arc<dyn Ask>] {
        &self.pages
    }

    /// \[EXTENSION\] It, waiting by `clock`, as a simulator gives it.
    #[must_use]
    pub fn timed(self, clock: Arc<dyn Clock>) -> PagesTarget {
        PagesTarget { clock, ..self }
    }

    /// A page node's answer to `request`, asked again while none answers,
    /// as a link lost or a page node started again leaves it for a while.
    fn ask(&self, request: &Request) -> Result<Answer> {
        let began = self.clock.now();
        loop {
            let tried = self.ask_once(request);
            if tried.is_ok() || passed(&*self.clock, began, self.wait.0) {
                return tried;
            }
            self.clock.sleep(self.wait.1);
        }
    }

    /// A page node's answer to `request`, from the one last answering or
    /// the next.
    fn ask_once(&self, request: &Request) -> Result<Answer> {
        let count = self.pages.len();
        let first = self.at.load(Ordering::Relaxed);
        let mut last = failed("CLUSTER.PAGE_NODES names no page node");
        for step in 0..count {
            let index = first.saturating_add(step).checked_rem(count).unwrap_or(0);
            let Some(asking) = self.pages.get(index) else { continue };
            match asking.ask(request) {
                Ok(Answer::Refused(Refusal::NoGroup)) => {
                    last = failed(&format!("page node {} keeps no range {}", asking.address(), self.range));
                }
                Ok(answer) => {
                    if unopened(&answer) {
                        last = refusal("a page node", &answer);
                        continue;
                    }
                    self.at.store(index, Ordering::Relaxed);
                    return Ok(answer);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// A page node's answer to a copy `request`, asked once of each until
    /// one answers, as `ask_once` asks, each awaited as long as a copy
    /// takes, `COPY_WAITS` times a request's (RULES.md D3730).
    fn ask_patiently(&self, request: &Request) -> Result<Answer> {
        let count = self.pages.len();
        let first = self.at.load(Ordering::Relaxed);
        let mut last = failed("CLUSTER.PAGE_NODES names no page node");
        for step in 0..count {
            let index = first.saturating_add(step).checked_rem(count).unwrap_or(0);
            let Some(asking) = self.pages.get(index) else { continue };
            match asking.ask_patiently(request, COPY_WAITS) {
                Ok(Answer::Refused(Refusal::NoGroup)) => {
                    last = failed(&format!("page node {} keeps no range {}", asking.address(), self.range));
                }
                Ok(answer) => return Ok(answer),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// \[EXTENSION\] The address of the page node it last had an answer
    /// from, as INFORMATION_SCHEMA.CLUSTER_RANGES shows it (RULES.md
    /// D3551).
    pub fn page_node(&self) -> Option<String> {
        self.pages.get(self.at.load(Ordering::Relaxed)).map(|asking| asking.address().to_owned())
    }

    /// \[EXTENSION\] What its link to each page node shows, by the page
    /// node's address (RULES.md D3551).
    pub fn links(&self) -> Vec<(String, LinkSeen)> {
        self.pages.iter().map(|asking| (asking.address().to_owned(), asking.seen())).collect()
    }

    /// \[EXTENSION\] Pins the newest checkpoint of `range` a page node keeps,
    /// giving its manifest and the position it holds the log through.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if no page node answers with one.
    pub fn pin(range: u64, pages: &[Arc<dyn Ask>]) -> Result<(u64, u64)> {
        let mut last = failed("CLUSTER.PAGE_NODES names no page node");
        for asking in pages {
            match asking.ask(&Request::Pin { group: range, holder: turborel_replication::nonce() }) {
                Ok(Answer::Pinned(pinned)) => return Ok((pinned.manifest, pinned.through.0)),
                Ok(answer) => last = refusal("a pin", &answer),
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

/// Whether `answer` tells of a range its page node keeps and has not
/// opened yet, so another page node is asked.
fn unopened(answer: &Answer) -> bool {
    matches!(answer, Answer::Refused(Refusal::Failed(why)) if why.contains("is not open yet"))
}

/// The error of `answer` to `what`, which is not its own.
fn refusal(what: &str, answer: &Answer) -> SqlError {
    if let Answer::Refused(Refusal::Failed(why)) = answer {
        // An object no page node has is no object, as a target says.
        if why.starts_with("no such object") {
            return SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3107: {what}: {why}"));
        }
        return failed(&format!("{what}: {why}"));
    }
    failed(&format!("{what} was answered so: {answer:?}"))
}

impl BackupTarget for PagesTarget {
    fn location(&self) -> String {
        format!("pages:{}", self.range)
    }
    fn begin(&self, name: &str) -> Result<u64> {
        self.own.begin(name)
    }
    fn write(&self, upload: u64, bytes: &[u8]) -> Result<()> {
        self.own.write(upload, bytes)
    }
    fn finish(&self, upload: u64) -> Result<()> {
        self.own.finish(upload)
    }
    fn abandon(&self, upload: u64) -> Result<()> {
        self.own.abandon(upload)
    }
    fn read(&self, name: &str, offset: u64, max: u32) -> Result<Vec<u8>> {
        if let Ok(bytes) = self.own.read(name, offset, max) {
            return Ok(bytes);
        }
        if after(name, self.pinned) {
            return Err(SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3107: no object {name}")));
        }
        let answer = self.ask(&Request::Get { group: self.range, name: name.to_owned(), offset, most: max })?;
        let Answer::Bytes(bytes) = answer else { return Err(refusal("a read", &answer)) };
        Ok(bytes)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let answer = self.ask(&Request::List { group: self.range, prefix: prefix.to_owned() })?;
        let Answer::Names(theirs) = answer else { return Err(refusal("a list", &answer)) };
        let mut names: Vec<String> = theirs.into_iter().filter(|name| !after(name, self.pinned)).collect();
        names.extend(self.own.list(prefix)?);
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }
    fn remove(&self, name: &str) -> Result<()> {
        // Only its own objects are removed; the page nodes' are let be.
        if self.own.size(name).is_ok() {
            return self.own.remove(name);
        }
        Ok(())
    }
    fn size(&self, name: &str) -> Result<u64> {
        if let Ok(size) = self.own.size(name) {
            return Ok(size);
        }
        let answer = self.ask(&Request::Size { group: self.range, name: name.to_owned() })?;
        let Answer::Size(size) = answer else { return Err(refusal("a size", &answer)) };
        Ok(size)
    }
    fn admits_copy(&self) -> Result<()> {
        // What the node writes is its own, in memory, and no page node
        // keeps it, so a copy made here would be gone as the node stops
        // (RULES.md D3550). A copy that is a range is made by the page node
        // (`copy_elsewhere`), and only another is asked here.
        Err(SqlError::new(
            Code::Unsupported,
            format!(
                "[EXTENSION] RULES.md D3550: range {} is written by a compute node, which keeps what it writes in memory, so a copy made here would be lost; a copy of a range is a range, named as 'range' and its number",
                self.range
            ),
        ))
    }
    fn copy_elsewhere(&self, _dir: &Path, copy: &Path, target: &RecoveryTarget) -> Option<Result<CopyReport>> {
        let to = copied_range(copy).filter(|to| *to != self.range)?;
        Some(self.copy_range(to, target))
    }
    fn keeps_history(&self) -> bool {
        // The range's history is its page node's, which shows its bytes
        // (RULES.md D3736).
        false
    }
}

/// \[DESIGN\] How many times a request's wait, CLUSTER.LOG_WAIT_MS, a copy
/// of a range is awaited (RULES.md D3923). The page node waits that long
/// at most for the parent to replay through the copy's point, and a copy
/// shares its parent's objects, so making it and answering take one
/// request's wait, as each node of a cluster is given the same.
pub(super) const COPY_WAITS: u32 = 2;

/// The range a copy at `copy` is made as, if `copy` is a range's path,
/// `/turborel/range` and its number, as `range7` beside the range's own
/// names it (RULES.md D3730).
pub fn copied_range(copy: &Path) -> Option<u64> {
    let name = copy.strip_prefix(range_path(0).parent()?).ok()?.to_str()?;
    let range = name.strip_prefix("range")?.parse::<u64>().ok().filter(|n| *n > 0)?;
    (range_path(range) == copy).then_some(range)
}

/// What a copy as of `target` asks for.
fn point_of(target: &RecoveryTarget) -> CopyPoint {
    match target {
        RecoveryTarget::End => CopyPoint::End,
        RecoveryTarget::Position(at) => CopyPoint::Position(Lsn(at.0)),
        RecoveryTarget::Time(micros) => CopyPoint::Time(*micros),
        RecoveryTarget::Point(name) => CopyPoint::Point(name.clone()),
    }
}

impl PagesTarget {
    /// Has the page node keeping the range make range `to` a copy of it as
    /// of `target`, asked once of each page node until one keeping the
    /// range answers, as a copy asked again might be made twice (RULES.md
    /// D3730).
    fn copy_range(&self, to: u64, target: &RecoveryTarget) -> Result<CopyReport> {
        let answer = self.ask_patiently(&Request::Copy { group: self.range, to, point: point_of(target) })?;
        if let Answer::Copied(made) = answer {
            return Ok(CopyReport {
                checkpoint: Lsn(made.checkpoint.0),
                branch: Lsn(made.branch.0),
                records: made.records,
                timeline: made.timeline,
            });
        }
        if let Answer::Refused(Refusal::Failed(why)) = &answer {
            let refused =
                SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3730: the copy of range {} was refused: {why}", self.range));
            // A point the page node's checkpoints and log do not reach is
            // told as a store's copy tells it.
            return Err(if why.contains("SQLSTATE TBB02") { refused.with_state(SqlState::RECOVERY_TARGET_NOT_REACHED) } else { refused });
        }
        Err(refusal("a copy", &answer))
    }

    /// \[EXTENSION\] Has the page node keeping the range restore it in
    /// place as of `target`, by `order`, which the node's own claim was
    /// made of (`roles/ordered.rs`), asked once of each page node until one keeping
    /// the range answers, as a restore asked again might be done twice
    /// (RULES.md D3750).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was refused, with SQLSTATE TBB02 if its point is
    /// not reached; SQLCODE -919 (SQLSTATE 40003) if no answer came, so
    /// whether it was restored is not known.
    pub fn restore_range(&self, target: &RecoveryTarget, order: &[u8]) -> Result<CopyReport> {
        let answer = self.ask_patiently(&Request::Restore { group: self.range, point: point_of(target), order: order.to_vec() }).map_err(|e| {
            SqlError::new(
                Code::Connection,
                format!(
                    "[EXTENSION] RULES.md D3750: the page node's answer to the restore of range {} was lost, so whether it was restored is not known: {}",
                    self.range, e.msg
                ),
            )
            .with_state(SqlState::STATEMENT_COMPLETION_UNKNOWN)
        })?;
        if let Answer::Copied(made) = answer {
            return Ok(CopyReport {
                checkpoint: Lsn(made.checkpoint.0),
                branch: Lsn(made.branch.0),
                records: made.records,
                timeline: made.timeline,
            });
        }
        if let Answer::Refused(Refusal::Failed(why)) = &answer {
            // The page node's refusal, its own SQLCODE and SQLSTATE left off.
            let told = why.split_once("): ").filter(|(head, _)| head.starts_with("SQLCODE")).map_or(why.as_str(), |(_, rest)| rest);
            let msg = format!("[EXTENSION] RULES.md D3750: the page node refused the restore of range {}, as {told}", self.range);
            let refused = SqlError::new(Code::Api, msg);
            return Err(if why.contains("SQLSTATE TBB02") { refused.with_state(SqlState::RECOVERY_TARGET_NOT_REACHED) } else { refused });
        }
        Err(refusal("a restore", &answer))
    }
}
