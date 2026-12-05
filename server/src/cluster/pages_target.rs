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

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use turborel::backup::{BackupTarget, MemoryTarget};
use turborel::error::{Code, Result, SqlError};
use turborel_replication::service::{Answer, Refusal, Request};

use super::clock::{Clock, passed, wall};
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
        // (RULES.md D3550).
        Err(SqlError::new(
            Code::Unsupported,
            format!(
                "[EXTENSION] RULES.md D3550: range {} is written by a compute node, which keeps what it writes in memory, so a copy made here would be lost; a range has no copies",
                self.range
            ),
        ))
    }
}
