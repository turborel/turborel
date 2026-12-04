//! \[DESIGN\] Blocks of postings (RULES.md D86). A term's postings, each a
//! document number, the term's frequency there and its places, are kept in
//! blocks of at most `MOST_BLOCK_DOCUMENTS` documents. Each block is an
//! entry keyed by its first document number (`keys.rs`), so the block keys
//! are a skip list over the term's documents (`cursor.rs`). Block i holds the
//! documents numbered from its key up to the next block's.
//!
//! A block's value is
//!
//! * a header of its documents n, the greatest frequency among them, and
//!   the bytes of the section after it, variable-length integers each;
//! * that section, the n document numbers, each the difference from the
//!   one before, the first from the block's key, and then the n
//!   frequencies, each shifted left one bit, the low bit set if its places
//!   are kept past the block (`Q` entries);
//! * the places of each document, each its length in bytes then its places
//!   (`postings.rs`), empty for one kept past the block.
//!
//! So a reader of document numbers stops at the header's length, and a
//! reader of one document's places skips the others' by their lengths.
//!
//! A document's places stay in its block while they take at most a
//! quarter of the room a block has (`inline_most`), so a block always
//! holds at least four. A block is written whole by the writer holding its
//! term's stripe lock (`FullTextIndex::term_lock`). A document is put in
//! its place, and a block past `MOST_BLOCK_DOCUMENTS` or its room is split
//! in two. The new block is keyed by its first document number and written
//! before the old is cut, so a reader may see a document twice, but never
//! miss it. Readers keep document numbers rising, so they give it once.

use std::ops::Bound;

use super::FullTextIndex;
use super::keys::{BLOCK_OVERHEAD, DocNo, block_docno, block_key, block_range, corrupt, overflow_key, put_varint, take_varint};
use super::numbers::{after_len, put_after, take_after, varint_len};
use crate::engine::tree::{Direction, Update};
use crate::error::Result;

/// \[DESIGN\] The most documents in a block.
pub(super) const MOST_BLOCK_DOCUMENTS: usize = 128;
/// \[DESIGN\] The bytes a document takes in a block besides its places, at
/// most. It covers its number's difference, its rows' part seven bytes at
/// most and its sequence's three (`numbers.rs`), its frequency's five and
/// its places' length's nine.
const MOST_POSTING_OVERHEAD: usize = 24;
/// The share of a block's room one document's places may take, as its
/// inverse, so a quarter.
const INLINE_SHARE: usize = 4;
/// The low bit of a frequency's value, set when its places are kept past the block.
const OVERFLOW_BIT: u64 = 1;

/// Where a document's places are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Places {
    /// In the block, as their bytes (`postings::positions_in`).
    Inline(Vec<u8>),
    /// Past it, in the term's `Q` entries of the document.
    Overflow,
}

/// One document of a term's block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Posting {
    /// The document's number.
    pub docno: DocNo,
    /// The term's frequency in it.
    pub frequency: u32,
    /// Its places.
    pub places: Places,
}

/// \[DESIGN\] (RULES.md D2902) A posting of a block read in place, its
/// places borrowed from the block's bytes, so a block a posting is put in
/// or taken from is rewritten with no allocation of each of its postings.
#[derive(Debug, Clone, Copy)]
pub(super) struct Seen<'a> {
    pub(super) docno: DocNo,
    pub(super) frequency: u32,
    /// Whether its places are kept past the block.
    pub(super) overflow: bool,
    pub(super) places: &'a [u8],
}

impl Posting {
    /// It, its places borrowed.
    pub(super) fn seen(&self) -> Seen<'_> {
        let (overflow, places): (bool, &[u8]) = match &self.places {
            Places::Inline(bytes) => (false, bytes),
            Places::Overflow => (true, &[]),
        };
        Seen { docno: self.docno, frequency: self.frequency, overflow, places }
    }
}

impl Seen<'_> {
    /// It, owning its places.
    pub(super) fn owned(self) -> Posting {
        let places = if self.overflow { Places::Overflow } else { Places::Inline(self.places.to_vec()) };
        Posting { docno: self.docno, frequency: self.frequency, places }
    }
}

/// What a posting weighs where a block is split, its places' bytes and
/// the most the rest of it takes.
trait Weighed {
    fn weight(&self) -> usize;
}

impl Weighed for Posting {
    fn weight(&self) -> usize {
        self.seen().weight()
    }
}

impl Weighed for Seen<'_> {
    fn weight(&self) -> usize {
        self.places.len().saturating_add(MOST_POSTING_OVERHEAD)
    }
}

/// A term's last block held in memory as postings are put in it, and
/// whether it is changed since it was read.
struct Held {
    first: u64,
    postings: Vec<Posting>,
    changed: bool,
}

/// The bytes a block of `term` may take, an entry's less its key's.
pub(super) fn block_room(max_entry: usize, term: usize) -> usize {
    max_entry.saturating_sub(term.saturating_add(BLOCK_OVERHEAD))
}

/// The most bytes of one document's places kept in a block of `room`.
pub(super) fn inline_most(room: usize) -> usize {
    room.checked_div(INLINE_SHARE).unwrap_or_default().saturating_sub(MOST_POSTING_OVERHEAD)
}

/// The value of a block keyed `first` holding `postings`, in order.
pub(super) fn encode(first: DocNo, postings: &[Posting]) -> Vec<u8> {
    encoded(first, postings.iter().map(Posting::seen))
}

/// The value of a block keyed `first` holding `postings`, in order, each
/// read three times.
pub(super) fn encoded<'a>(first: DocNo, postings: impl Iterator<Item = Seen<'a>> + Clone) -> Vec<u8> {
    let mut ids = Vec::new();
    let mut before = first;
    let mut n = 0_u64;
    for posting in postings.clone() {
        put_after(&mut ids, before, posting.docno);
        before = posting.docno;
        n = n.saturating_add(1);
    }
    let mut most = 0_u32;
    for posting in postings.clone() {
        put_varint(&mut ids, (u64::from(posting.frequency) << 1_u32) | u64::from(posting.overflow));
        most = most.max(posting.frequency);
    }
    let mut out = Vec::with_capacity(ids.len().saturating_add(MOST_POSTING_OVERHEAD));
    put_varint(&mut out, n);
    put_varint(&mut out, u64::from(most));
    put_varint(&mut out, u64::try_from(ids.len()).unwrap_or(u64::MAX));
    out.extend_from_slice(&ids);
    for posting in postings {
        put_varint(&mut out, u64::try_from(posting.places.len()).unwrap_or(u64::MAX));
        out.extend_from_slice(posting.places);
    }
    out
}

/// A count read from a block, as a `usize`.
fn count(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| corrupt())
}

/// A block's header, as its documents, its greatest frequency, its numbers'
/// and frequencies' section, and the places after it.
fn header(value: &[u8]) -> Result<(usize, u64, &[u8], &[u8])> {
    let (n, rest) = take_varint(value)?;
    let (most, rest) = take_varint(rest)?;
    let (length, rest) = take_varint(rest)?;
    let (ids, places) = rest.split_at_checked(count(length)?).ok_or_else(corrupt)?;
    Ok((count(n)?, most, ids, places))
}

/// The document numbers of the block keyed `first` of value `value`, and
/// its numbers' and frequencies' section past them.
fn numbers_of(first: DocNo, value: &[u8]) -> Result<(Vec<DocNo>, &[u8])> {
    let (n, _, mut ids, _) = header(value)?;
    let mut out = Vec::with_capacity(n.min(MOST_BLOCK_DOCUMENTS));
    let mut at = first;
    for _ in 0..n {
        let (next, rest) = take_after(ids, at)?;
        at = next;
        out.push(at);
        ids = rest;
    }
    Ok((out, ids))
}

/// The document numbers of the block keyed `first` of value `value`, and
/// the term's frequency in each.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed.
pub(super) fn frequencies(first: DocNo, value: &[u8]) -> Result<(Vec<DocNo>, Vec<u32>)> {
    let (numbers, mut ids) = numbers_of(first, value)?;
    let mut out = Vec::with_capacity(numbers.len());
    for _ in &numbers {
        let (flagged, rest) = take_varint(ids)?;
        ids = rest;
        out.push(u32::try_from(flagged >> 1_u32).map_err(|_| corrupt())?);
    }
    Ok((numbers, out))
}

/// The postings of the block keyed `first` of value `value`.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed.
pub(super) fn decode(first: DocNo, value: &[u8]) -> Result<Vec<Posting>> {
    Ok(seen(first, value)?.into_iter().map(Seen::owned).collect())
}

/// The postings of the block keyed `first` of value `value`, read in
/// place.
pub(super) fn seen(first: DocNo, value: &[u8]) -> Result<Vec<Seen<'_>>> {
    let (numbers, mut ids) = numbers_of(first, value)?;
    let (_, _, _, mut places) = header(value)?;
    let mut out = Vec::with_capacity(numbers.len());
    for docno in numbers {
        let (flagged, after_ids) = take_varint(ids)?;
        ids = after_ids;
        let (length, sized) = take_varint(places)?;
        let (bytes, after_places) = sized.split_at_checked(count(length)?).ok_or_else(corrupt)?;
        places = after_places;
        let frequency = u32::try_from(flagged >> 1_u32).map_err(|_| corrupt())?;
        let overflow = flagged & OVERFLOW_BIT != 0;
        out.push(Seen { docno, frequency, overflow, places: if overflow { &[] } else { bytes } });
    }
    Ok(out)
}

/// Whether a block keyed `first` of `postings` fits a block of `room`.
pub(super) fn fits(first: DocNo, postings: &[Posting], room: usize) -> bool {
    postings.len() <= MOST_BLOCK_DOCUMENTS && encode(first, postings).len() <= room
}

/// Where to split `postings`, too many for one block. It splits off the
/// last posting if that was just put there, so blocks filled in order stay
/// full. Otherwise it splits where the bytes before reach half.
fn split_at<P: Weighed>(postings: &[P], appended: bool) -> usize {
    let last = postings.len().saturating_sub(1);
    if appended {
        return last;
    }
    let half = postings.iter().map(Weighed::weight).sum::<usize>().checked_div(2).unwrap_or_default();
    let mut bytes = 0_usize;
    for (at, posting) in postings.iter().enumerate() {
        bytes = bytes.saturating_add(posting.weight());
        if bytes >= half {
            return at.saturating_add(1).clamp(1, last);
        }
    }
    last
}

/// A block filled in order, as a load fills it, its size kept as each
/// posting is added, so it is never encoded to learn whether one fits.
pub(super) struct Builder {
    /// Its key's document number, and its last's.
    first: DocNo,
    last: DocNo,
    most: u32,
    /// The bytes of its numbers' and frequencies' section, and of its
    /// places.
    ids: usize,
    places: usize,
    pub postings: Vec<Posting>,
}

impl Builder {
    /// An empty block keyed `first`.
    pub fn new(first: DocNo) -> Builder {
        Builder { first, last: first, most: 0, ids: 0, places: 0, postings: Vec::new() }
    }

    /// Its key's document number.
    pub fn first(&self) -> DocNo {
        self.first
    }

    /// Adds `posting`, numbered past its last, if the block then still
    /// fits `room`, and gives it back if not.
    pub fn add(&mut self, posting: Posting, room: usize) -> Option<Posting> {
        let flag = u64::from(matches!(posting.places, Places::Overflow));
        let place_bytes = match &posting.places {
            Places::Inline(bytes) => bytes.len(),
            Places::Overflow => 0,
        };
        let ids = self
            .ids
            .saturating_add(after_len(self.last, posting.docno))
            .saturating_add(varint_len((u64::from(posting.frequency) << 1_u32) | flag));
        let places = self.places.saturating_add(varint_len(u64::try_from(place_bytes).unwrap_or(u64::MAX))).saturating_add(place_bytes);
        let most = self.most.max(posting.frequency);
        let n = self.postings.len().saturating_add(1);
        let head = varint_len(u64::try_from(n).unwrap_or(u64::MAX))
            .saturating_add(varint_len(u64::from(most)))
            .saturating_add(varint_len(u64::try_from(ids).unwrap_or(u64::MAX)));
        if n > MOST_BLOCK_DOCUMENTS || head.saturating_add(ids).saturating_add(places) > room {
            return Some(posting);
        }
        (self.ids, self.places, self.most, self.last) = (ids, places, most, posting.docno);
        self.postings.push(posting);
        None
    }
}

impl FullTextIndex {
    /// The bytes a block of `term` may take.
    pub(super) fn room(&self, term: &[u8]) -> usize {
        block_room(self.tree.max_entry(), term.len())
    }

    /// The block of `term` covering document number `docno`, as its first
    /// number and value. It is the last whose key is at most `docno`, else
    /// the first.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if a key is malformed.
    pub(super) fn covering(&self, term: &[u8], docno: DocNo) -> Result<Option<(DocNo, Vec<u8>)>> {
        let (lower, upper) = block_range(term);
        let bound = block_key(term, docno);
        let before = self.tree.scan(Bound::Included(&lower), Bound::Included(&bound), Direction::Backward).next().transpose()?;
        let found = match before {
            Some(found) => Some(found),
            None => self.tree.scan(Bound::Included(&lower), Bound::Excluded(&upper), Direction::Forward).next().transpose()?,
        };
        found.map(|(key, value)| Ok((block_docno(&key, term)?, value))).transpose()
    }

    /// The posting of `term` in document `docno`, if any.
    ///
    /// # Errors
    ///
    /// As `covering`.
    pub(super) fn posting(&self, term: &[u8], docno: DocNo) -> Result<Option<Posting>> {
        let Some((first, value)) = self.covering(term, docno)? else { return Ok(None) };
        Ok(decode(first, &value)?.into_iter().find(|p| p.docno == docno))
    }

    /// Puts `posting` in `term`'s blocks, the caller holding its stripe
    /// lock. It goes in its place in the block covering it, which is split
    /// if past its room or count. A term's first posting gets a block of
    /// its own.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if a block is malformed.
    pub(super) fn put_posting(&self, term: &[u8], posting: Posting) -> Result<()> {
        let room = self.room(term);
        let Some((first, value)) = self.covering(term, posting.docno)? else {
            return self.write_block(term, posting.docno, &[posting]);
        };
        // Read in place and encoded once if it fits (RULES.md D2902).
        let mut postings = seen(first, &value)?;
        let at = postings.partition_point(|p| p.docno < posting.docno);
        let start = first.min(posting.docno);
        if postings.get(at).is_some_and(|p| p.docno == posting.docno) {
            postings.remove(at);
        }
        postings.insert(at, posting.seen());
        let mut kept = start == first;
        let whole = (postings.len() <= MOST_BLOCK_DOCUMENTS).then(|| encoded(start, postings.iter().copied()));
        let left = match whole.filter(|value| value.len() <= room) {
            Some(value) => value,
            None => {
                let right = postings.split_off(split_at(&postings, at.saturating_add(1) == postings.len()));
                let right_first = right.first().map_or(start, |p| p.docno);
                self.put_block(term, right_first, encoded(right_first, right.into_iter()))?;
                kept |= right_first == first;
                encoded(start, postings.iter().copied())
            }
        };
        self.put_block(term, start, left)?;
        if !kept {
            self.tree.delete(&block_key(term, first))?;
        }
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1568) Puts `postings`, in the order given, in
    /// `term`'s blocks, the caller holding its stripe lock, leaving the
    /// blocks `put_posting` of each in turn leaves. A posting past every
    /// document of the term's last block goes there, as it would, but in
    /// memory, so a block filled by many is written once. Any other is put
    /// by `put_posting`, the block held written first.
    ///
    /// # Errors
    ///
    /// As `put_posting`.
    pub(super) fn put_postings(&self, term: &[u8], postings: Vec<Posting>) -> Result<()> {
        let room = self.room(term);
        let mut last = self.last_block(term)?;
        for posting in postings {
            if last.as_ref().is_some_and(|held| held.postings.last().is_some_and(|p| p.docno >= posting.docno)) {
                self.written(term, last.take())?;
                self.put_posting(term, posting)?;
                last = self.last_block(term)?;
                continue;
            }
            let Some(held) = last.as_mut() else {
                last = Some(Held { first: posting.docno, postings: vec![posting], changed: true });
                continue;
            };
            held.postings.push(posting);
            held.changed = true;
            if !fits(held.first, &held.postings, room) {
                let right = held.postings.split_off(split_at(&held.postings, true));
                let right_first = right.first().map_or(held.first, |p| p.docno);
                self.write_block(term, held.first, &held.postings)?;
                last = Some(Held { first: right_first, postings: right, changed: true });
            }
        }
        self.written(term, last)
    }

    /// The last block of `term`, held to be put in, if it has any.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if a block is malformed.
    fn last_block(&self, term: &[u8]) -> Result<Option<Held>> {
        let (lower, upper) = block_range(term);
        let found = self.tree.scan(Bound::Included(&lower), Bound::Excluded(&upper), Direction::Backward).next().transpose()?;
        found
            .map(|(key, value)| {
                let first = block_docno(&key, term)?;
                Ok(Held { first, postings: decode(first, &value)?, changed: false })
            })
            .transpose()
    }

    /// Writes `held`, if it was changed.
    fn written(&self, term: &[u8], held: Option<Held>) -> Result<()> {
        match held {
            Some(Held { first, postings, changed: true }) => self.write_block(term, first, &postings),
            Some(Held { changed: false, .. }) | None => Ok(()),
        }
    }

    /// Writes the block of `term` keyed `first` holding `postings`.
    fn write_block(&self, term: &[u8], first: DocNo, postings: &[Posting]) -> Result<()> {
        self.put_block(term, first, encode(first, postings))
    }

    /// Writes the block of `term` keyed `first` of value `value`.
    fn put_block(&self, term: &[u8], first: DocNo, value: Vec<u8>) -> Result<()> {
        self.tree.update(&block_key(term, first), |_| Ok(Update::Put(value)))
    }

    /// Takes the posting of `term` in document `docno` out of its block,
    /// the caller holding its stripe lock. The block is deleted if emptied.
    /// It gives the posting taken, if there was one.
    ///
    /// # Errors
    ///
    /// As `put_posting`.
    pub(super) fn take_posting(&self, term: &[u8], docno: DocNo) -> Result<Option<Posting>> {
        let Some((first, value)) = self.covering(term, docno)? else { return Ok(None) };
        let mut postings = seen(first, &value)?;
        let Some(at) = postings.iter().position(|p| p.docno == docno) else { return Ok(None) };
        let taken = postings.remove(at).owned();
        if postings.is_empty() {
            self.tree.delete(&block_key(term, first))?;
        } else {
            self.put_block(term, first, encoded(first, postings.into_iter()))?;
        }
        Ok(Some(taken))
    }

    /// Deletes every chunk of `term`'s places past its block in document
    /// `docno`. They are numbered from 0 without a gap, so the first missing
    /// ends them.
    ///
    /// # Errors
    ///
    /// The tree's.
    pub(super) fn delete_overflow(&self, term: &[u8], docno: DocNo) -> Result<()> {
        for chunk in 0..=u16::MAX {
            if self.tree.delete(&overflow_key(term, docno, chunk))?.is_none() {
                break;
            }
        }
        Ok(())
    }
}
