//! \[DESIGN\] The encodings a pager file's pages pass through (RULES.md
//! D30, D48). A durable file's page takes the pipeline set as it is
//! written, and names it by its ids (`named.rs`). A scratch file's page
//! takes the one a `LivePipeline` holds as it is written. So a spill area
//! made before a table is encrypted writes its pages encrypted from then
//! on, those still in its pool among them.
//!
//! A scratch file's stored content begins with a byte naming which of the
//! pipelines it was written through encoded it. The first is the one its
//! header names. Nothing but the file's maker reads it, so the pipelines
//! are kept in memory, at most `MAX_PIPELINES`.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use super::super::encoding::{EncodingId, LivePipeline, Pipeline};
use super::named::Named;
use crate::error::{Code, Result, SqlError};
use crate::sync::lock_builtin;

/// \[DESIGN\] The most pipelines one scratch file is written through, as
/// many as a byte names. Pipelines of the same encodings count once. Only
/// that many changes of SPILL.ENCODINGS and of the first encryption in use,
/// in the life of one spill area, exceed it.
const MAX_PIPELINES: usize = 256;

/// The encodings of a pager file's pages.
pub(super) enum Encoded {
    /// A durable file's, each page naming its own.
    Named(Named),
    /// A scratch file's.
    Live(Live),
}

/// A scratch file's encodings, where it takes them and those it took.
pub(super) struct Live {
    source: Arc<LivePipeline>,
    taken: Mutex<Taken>,
}

/// The pipelines a scratch file was written through, each with its ids,
/// read without a call into a plug-in under the lock (RULES.md R-ERR-4). It
/// holds the one it writes through now, and which setting of the source
/// that is.
struct Taken {
    used: Vec<(Vec<EncodingId>, Arc<Pipeline>)>,
    now: usize,
    seen: u64,
}

impl Encoded {
    /// A scratch file's, taken from `source`, and the pipeline its header
    /// names, which is the one `source` holds now.
    pub(super) fn live(source: &Arc<LivePipeline>) -> (Encoded, Pipeline) {
        let (seen, first) = source.current();
        let used = vec![(first.ids(), Arc::clone(&first))];
        let taken = Mutex::new(Taken { used, now: 0, seen });
        (Encoded::Live(Live { source: Arc::clone(source), taken }), Pipeline::clone(&first))
    }

    /// The ids of the pipeline pages are written through now. A scratch
    /// file has none, as its pages name no formats a file settles in.
    pub(super) fn current_ids(&self) -> Vec<EncodingId> {
        match self {
            Encoded::Named(named) => named.current().ids(),
            Encoded::Live(_) => Vec::new(),
        }
    }

    /// Whether it is a durable file's, each page naming its own.
    pub(super) fn is_named(&self) -> bool {
        matches!(self, Encoded::Named(_))
    }

    /// Whether a page whose body names `ids` holds its content as it is. A
    /// durable file's page does if it names no encoding. A scratch file's
    /// never does, as each page's content begins with its tag.
    pub(super) fn plain(&self, ids: &[EncodingId]) -> bool {
        match self {
            Encoded::Named(_) => ids.is_empty(),
            Encoded::Live(_) => false,
        }
    }

    /// Sets the pipeline a durable file writes through from now on. A
    /// scratch file's is its source's.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 for a scratch file.
    pub(super) fn set(&self, pipeline: Pipeline) -> Result<()> {
        match self {
            Encoded::Named(named) => {
                named.set(pipeline);
                Ok(())
            }
            Encoded::Live(_) => Err(SqlError::new(Code::Api, "[DESIGN] a scratch file's pipeline is the one its source holds")),
        }
    }

    /// The most bytes it adds to content. For a durable file it is the
    /// current pipeline's growth. For a scratch file it is the tag and the
    /// growth of the pipeline its header names, and what a later one adds
    /// past that goes to overflow pages.
    pub(super) fn overhead(&self) -> usize {
        match self {
            Encoded::Named(named) => named.current().overhead(),
            Encoded::Live(live) => {
                let first = lock_builtin(&live.taken).used.first().map(|(_, p)| Arc::clone(p));
                first.map_or(0, |p| p.overhead()).saturating_add(1)
            }
        }
    }

    /// `input`, of the page `context`, encoded, and the ids of the
    /// pipeline it passed through, for the page to name.
    ///
    /// # Errors
    ///
    /// The encodings'. SQLCODE -910 if a scratch file would pass
    /// `MAX_PIPELINES`.
    pub(super) fn encode<'a>(&self, context: u64, input: &'a [u8]) -> Result<(Vec<EncodingId>, Cow<'a, [u8]>)> {
        match self {
            Encoded::Named(named) => named.encode(context, input),
            Encoded::Live(live) => {
                let (tag, pipeline) = live.now()?;
                let encoded = pipeline.encode(context, input)?;
                let mut out = Vec::with_capacity(encoded.len().saturating_add(1));
                out.push(tag);
                out.extend_from_slice(&encoded);
                Ok((pipeline.ids(), Cow::Owned(out)))
            }
        }
    }

    /// `input`, of the page `context`, whose body names `ids`, decoded.
    ///
    /// # Errors
    ///
    /// The encodings'. SQLCODE -910 if a durable file's page names an
    /// encoding the file was not opened with. SQLCODE -916 if a scratch
    /// file's content names no pipeline it was written through.
    pub(super) fn decode<'a>(&self, context: u64, ids: &[EncodingId], input: &'a [u8]) -> Result<Cow<'a, [u8]>> {
        match self {
            Encoded::Named(named) => named.decode(context, ids, input),
            Encoded::Live(live) => {
                let unnamed = || SqlError::new(Code::Corrupt, "[DESIGN] a scratch file's page names no pipeline it was written through");
                let (&tag, rest) = input.split_first().ok_or_else(unnamed)?;
                let pipeline = lock_builtin(&live.taken).used.get(usize::from(tag)).map(|(_, p)| Arc::clone(p)).ok_or_else(unnamed)?;
                pipeline.decode(context, rest)
            }
        }
    }
}

impl Live {
    /// The pipeline to write through now, and its tag. It is the source's,
    /// taken again only once the source is set again. A pipeline of the
    /// same encodings as one taken before replaces it under its tag,
    /// because its encodings' output records what decoding needs (RULES.md
    /// D48).
    fn now(&self) -> Result<(u8, Arc<Pipeline>)> {
        let (setting, current) = self.source.current();
        let seen = lock_builtin(&self.taken).seen;
        if seen != setting {
            self.take(setting, current)?;
        }
        let taken = lock_builtin(&self.taken);
        let pipeline = taken.used.get(taken.now).map(|(_, p)| Arc::clone(p));
        let tag = u8::try_from(taken.now).ok();
        tag.zip(pipeline).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a scratch file's pipeline is not among those it took"))
    }

    /// Writes through `current`, the source's `setting`th, from now on.
    fn take(&self, setting: u64, current: Arc<Pipeline>) -> Result<()> {
        let ids = current.ids();
        let mut taken = lock_builtin(&self.taken);
        let at = match taken.used.iter().position(|(used, _)| *used == ids) {
            Some(at) => at,
            None => taken.used.len(),
        };
        if at >= MAX_PIPELINES {
            return Err(SqlError::new(
                Code::Api,
                format!("[DESIGN] a scratch file is written through at most {MAX_PIPELINES} pipelines (RULES.md D48)"),
            ));
        }
        match taken.used.get_mut(at) {
            Some(slot) => *slot = (ids, current),
            None => taken.used.push((ids, current)),
        }
        (taken.now, taken.seen) = (at, setting);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
