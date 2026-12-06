//! \[DESIGN\] (RULES.md D1255) A lane's character strings, held in chunks
//! that never move. A chunk is a buffer made once with its room and
//! filled no further than that, so a text written stays where it was
//! written. A lane that grows copies no text it holds, and gives no
//! buffer back to take a larger one. A group's text is told by its chunk
//! and where it lies there, so groups put in another order (`gather`)
//! keep their texts where they are, and no byte of them is copied.
//!
//! A new chunk is made with room for as much text as the lane holds, at
//! least `FIRST` and at most `MOST`. So a lane of few short texts holds
//! little, a lane of many makes few chunks, and no lane holds more room
//! unfilled than its texts fill or than `MOST`. A text longer than `MOST`
//! has a chunk of its own, of its length, and the chunk open before it
//! stays open. Nothing here is sized by an estimate of the groups, which
//! a planner misses by far where the keys are texts.
//!
//! The room of every chunk is counted as the chunk is made (`bytes`), so
//! what holds the lane charges its grant with room before a text fills
//! it.

use std::sync::Arc;

use crate::storage::mask::index;

/// \[DESIGN\] The room of a lane's first chunk, in bytes. A lane of a few
/// short texts, a table of a handful of groups, holds one small buffer
/// and no more. First chunks across a wide range of sizes cost the same,
/// so the choice is of memory alone, a kibibyte a lane, which a
/// grouping's partitions hold of each text column while their keys are
/// few.
const FIRST: usize = 1 << 10;

/// \[DESIGN\] The most room a chunk is made with, in bytes, but for a
/// text longer than it. Chunks from tens of kibibytes to many mebibytes
/// cost a grouping the same, so what chooses among them is the statement
/// that runs next. A grouping's chunks are freed when it ends, and an
/// allocator that keeps freed memory hands the next statement only the
/// blocks its requests fit, which small chunks leave it too few of. A
/// mebibyte is the least that leaves the next statement room it can use.
/// A lane holds
/// one chunk part filled, so a grouping's partitions hold at most a
/// mebibyte a text column each unfilled, and only once each holds that
/// much text.
const MOST: usize = 1 << 20;

/// \[DESIGN\] (RULES.md D3900) The octets of a text its words hold
/// whole, four beside its length and eight in the second word, as the
/// strings of Neumann and Freitag (CIDR 2020) keep a short string in
/// place and the prefix of a long one. Texts compared no longer than this are equal
/// as their words are, and no chunk is read. Of a longer one the words
/// tell most texts apart before their chunks are read.
pub(super) const INLINE: usize = 12;

/// The octets of a text the first word holds beside its length.
const PREFIX: usize = 4;

/// The bits a text's length is shifted by in its first word.
const LENGTH_SHIFT: u32 = 32;

/// `octets` as strings compare padded, without their trailing spaces
/// [X3.135-1986 §5.11 GR5].
pub(super) fn unspaced(octets: &[u8]) -> &[u8] {
    let end = octets.iter().rposition(|&octet| octet != b' ').map_or(0, |last| last.saturating_add(1));
    octets.get(..end).unwrap_or(octets)
}

/// The words of `octets`, as `header` gives them of octets compared as
/// they are.
pub(super) fn header_of(octets: &[u8]) -> [u64; 2] {
    let word = |from: usize, to: usize| {
        let mut bytes = [0_u8; 8];
        let part = octets.get(from..to.min(octets.len())).unwrap_or_default();
        bytes.iter_mut().zip(part).for_each(|(byte, &octet)| *byte = octet);
        u64::from_le_bytes(bytes)
    };
    let length = u64::try_from(octets.len()).unwrap_or(u64::MAX).checked_shl(LENGTH_SHIFT).unwrap_or(0);
    [length | word(0, PREFIX), word(PREFIX, INLINE)]
}

/// \[DESIGN\] (RULES.md D3900) The words of `text` in a row: the length
/// of the octets it is compared by, those of a lane compared unpadded or
/// else without its trailing spaces, beside their first four, then the
/// next eight. Octets past its length are 0.
pub(super) fn header(text: &str, unpadded: bool) -> [u64; 2] {
    let octets = if unpadded { text.as_bytes() } else { unspaced(text.as_bytes()) };
    header_of(octets)
}

/// The length of the octets a text's first word tells.
pub(super) fn compared_len(first: u64) -> usize {
    usize::try_from(first.checked_shr(LENGTH_SHIFT).unwrap_or(0)).unwrap_or(usize::MAX)
}

/// Where a group's text lies, by its chunk and from where to where in it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Span {
    chunk: u32,
    from: u32,
    to: u32,
}

/// A lane's texts in chunks, and where each group's lies.
#[derive(Debug, Default)]
pub(super) struct Chunks {
    /// The chunks, each made with its room and never grown. A chunk is
    /// shared where another lane's chunk was taken whole as one of these
    /// (`extend_shared`, RULES.md D1411). Only a chunk held alone is
    /// written to.
    buffers: Vec<Arc<String>>,
    /// What each chunk is charged. That is its room, of one made here, or twice
    /// the octets of the texts it was shared for, of one shared.
    charged: Vec<usize>,
    /// Each group's text, a null's empty.
    spans: Vec<Span>,
    /// The chunk texts are appended to.
    open: usize,
    /// The bytes of text its chunks hold.
    held: usize,
    /// The bytes its chunks are charged, the sum of `charged`.
    room: usize,
}

impl Chunks {
    /// No text yet, with one chunk of room for `bytes` of text, as much as
    /// a chunk tells of, so texts whose whole length is known lie in one
    /// buffer of that length.
    pub(super) fn with_room(bytes: usize) -> Chunks {
        let mut texts = Chunks::default();
        let room = bytes.min(index(u32::MAX));
        texts.buffers.push(Arc::new(String::with_capacity(room)));
        texts.charged.push(room);
        texts.room = room;
        texts
    }

    /// Group `g`'s text. An empty one reads no chunk.
    pub(super) fn get(&self, g: usize) -> Option<&str> {
        let span = self.spans.get(g)?;
        if span.from == span.to {
            return Some("");
        }
        self.buffers.get(index(span.chunk))?.get(index(span.from)..index(span.to))
    }

    /// \[DESIGN\] (RULES.md D3900) Group `g`'s text as its octets. A span
    /// is of a text written whole, so where its characters begin is not
    /// tested, and an empty one reads no chunk.
    pub(super) fn octets(&self, g: usize) -> Option<&[u8]> {
        let span = self.spans.get(g)?;
        if span.from == span.to {
            return Some(&[]);
        }
        self.buffers.get(index(span.chunk))?.as_bytes().get(index(span.from)..index(span.to))
    }

    /// How many groups' texts it holds.
    pub(super) fn groups(&self) -> usize {
        self.spans.len()
    }

    /// \[DESIGN\] (RULES.md D3900) The word of a row that tells where group
    /// `g`'s text lies, its chunk in the high half and where it begins in
    /// the low, so a compare of long texts reads the row and the text, not
    /// the span between.
    pub(super) fn span_word(&self, g: usize) -> u64 {
        self.spans.get(g).map_or(0, |span| u64::from(span.chunk).checked_shl(LENGTH_SHIFT).unwrap_or(0) | u64::from(span.from))
    }

    /// \[DESIGN\] (RULES.md D3900) The `len` octets of a text from where the
    /// row's word `word` tells it begins (`span_word`).
    pub(super) fn octets_at(&self, word: u64, len: usize) -> Option<&[u8]> {
        if len == 0 {
            return Some(&[]);
        }
        let chunk = usize::try_from(word.checked_shr(LENGTH_SHIFT).unwrap_or(0)).ok()?;
        let from = usize::try_from(word & u64::from(u32::MAX)).ok()?;
        self.buffers.get(chunk)?.as_bytes().get(from..from.checked_add(len)?)
    }

    /// Appends `text` as a new group's, and returns whether the lane can tell
    /// where it lies, which it cannot of a text of four gibibytes or more.
    pub(super) fn push(&mut self, text: &str) -> bool {
        let span = self.written(text);
        span.inspect(|&span| self.spans.push(span)).is_some()
    }

    /// Writes `text` to a chunk held alone and gives where it lies there.
    fn written(&mut self, text: &str) -> Option<Span> {
        u32::try_from(text.len()).ok()?;
        let fits = self
            .buffers
            .get_mut(self.open)
            .and_then(Arc::get_mut)
            .is_some_and(|chunk| chunk.capacity().saturating_sub(chunk.len()) >= text.len());
        let at = if fits { self.open } else { self.opened(text.len()) };
        let chunk = self.buffers.get_mut(at).and_then(Arc::get_mut)?;
        let from = chunk.len();
        chunk.push_str(text);
        let span = Span { chunk: u32::try_from(at).ok()?, from: u32::try_from(from).ok()?, to: u32::try_from(chunk.len()).ok()? };
        self.held = self.held.saturating_add(text.len());
        Some(span)
    }

    /// Makes the chunk a text of `len` bytes is appended to, and gives
    /// its place. A text longer than `MOST` takes a chunk of its own and
    /// the open chunk stays open. Any other opens a new chunk, with room
    /// for as much text as the lane holds, between `FIRST` and `MOST`.
    fn opened(&mut self, len: usize) -> usize {
        let at = self.buffers.len();
        let room = if len > MOST { len } else { self.held.clamp(FIRST, MOST).max(len) };
        self.buffers.push(Arc::new(String::with_capacity(room)));
        self.charged.push(room);
        self.room = self.room.saturating_add(room);
        if len <= MOST {
            self.open = at;
        }
        at
    }

    /// Appends a null's place, an empty text where the next would begin.
    pub(super) fn push_null(&mut self) {
        let end = self.buffers.get(self.open).map_or(0, |chunk| chunk.len());
        let told = u32::try_from(self.open).ok().zip(u32::try_from(end).ok());
        self.spans.push(told.map_or_else(Span::default, |(chunk, at)| Span { chunk, from: at, to: at }));
    }

    /// Appends the texts of `other`'s groups at `places` as new groups',
    /// in that order, a null's empty. Each is copied once, into a chunk
    /// that is not grown.
    pub(super) fn extend(&mut self, other: &Chunks, places: &[u32]) {
        self.spans.reserve(places.len());
        for &i in places {
            // A text another lane tells is one this lane can tell.
            if !self.push(other.get(index(i)).unwrap_or("")) {
                self.push_null();
            }
        }
    }

    /// \[DESIGN\] (RULES.md D1411) As `extend`, but no text is copied.
    /// Each chunk of `other` a text of theirs lies in is shared as one of
    /// these, once a call, and the group told where its text lies there.
    /// Such a chunk is charged twice the octets of the texts taken of it,
    /// the most the bound of `settle` lets the lanes that share it hold,
    /// until it is settled.
    pub(super) fn extend_shared(&mut self, other: &Chunks, places: &[u32]) {
        self.spans.reserve(places.len());
        let mut shared: Vec<Option<u32>> = vec![None; other.buffers.len()];
        for &i in places {
            let Some((span, slot)) = other.spans.get(index(i)).and_then(|&span| Some((span, shared.get_mut(index(span.chunk))?))) else {
                self.push_null();
                continue;
            };
            let Some(place) = slot.or_else(|| self.taken(other.buffers.get(index(span.chunk))?)) else {
                self.push_null();
                continue;
            };
            *slot = Some(place);
            let octets = index(span.to.saturating_sub(span.from));
            if let Some(charge) = self.charged.get_mut(index(place)) {
                *charge = charge.saturating_add(octets.saturating_mul(2));
            }
            self.room = self.room.saturating_add(octets.saturating_mul(2));
            self.held = self.held.saturating_add(octets);
            self.spans.push(Span { chunk: place, ..span });
        }
    }

    /// Shares `chunk` as one of these, charged nothing yet, and gives its
    /// place.
    fn taken(&mut self, chunk: &Arc<String>) -> Option<u32> {
        let place = u32::try_from(self.buffers.len()).ok()?;
        self.buffers.push(Arc::clone(chunk));
        self.charged.push(0);
        Some(place)
    }

    /// Gives `each` the address of each of its chunks.
    pub(super) fn addresses(&self, each: &mut impl FnMut(usize)) {
        self.buffers.iter().for_each(|chunk| each(Arc::as_ptr(chunk).addr()));
    }

    /// \[DESIGN\] (RULES.md D1411) Gives `each` every chunk, shared or
    /// not, told by its address, with its room and the octets of its
    /// groups' texts that lie there.
    pub(super) fn chunk_octets(&self, each: &mut impl FnMut(usize, usize, usize)) {
        for (chunk, octets) in self.buffers.iter().zip(self.octets_by_chunk()) {
            each(Arc::as_ptr(chunk).addr(), chunk.capacity(), octets);
        }
    }

    /// The octets of its groups' texts in each chunk.
    fn octets_by_chunk(&self) -> Vec<usize> {
        let mut sums = vec![0_usize; self.buffers.len()];
        for span in &self.spans {
            if let Some(sum) = sums.get_mut(index(span.chunk)) {
                *sum = sum.saturating_add(index(span.to.saturating_sub(span.from)));
            }
        }
        sums
    }

    /// \[DESIGN\] (RULES.md D1411) Settles each chunk as `judge` says,
    /// told its address and its room. It is copied out where it gives none,
    /// its texts copied into chunks held alone and the chunk let go. It is kept
    /// where it gives the octets every lane that shares the chunk took of
    /// it, and charged its room in the share its own texts are of those.
    /// A chunk it judges with no octets taken, one it made or kept
    /// before, keeps its charge. A text copied is a group's still, where
    /// its span tells, so nothing that reads the group by its number
    /// reads it elsewhere.
    pub(super) fn settle(&mut self, judge: &impl Fn(usize, usize) -> Option<usize>) -> bool {
        let judged: Vec<Option<usize>> = self.buffers.iter().map(|chunk| judge(Arc::as_ptr(chunk).addr(), chunk.capacity())).collect();
        let mine = self.octets_by_chunk();
        for (((charge, chunk), taken), octets) in self.charged.iter_mut().zip(&self.buffers).zip(&judged).zip(mine) {
            if let Some(all) = taken.filter(|&all| all > 0) {
                *charge = chunk.capacity().saturating_mul(octets).div_ceil(all);
            }
        }
        let moved = judged.contains(&None);
        if moved {
            self.copied_out(&judged);
        }
        self.room = self.charged.iter().fold(0, |sum, &charge| sum.saturating_add(charge));
        moved
    }

    /// Copies the texts of every chunk `judged` gives none of into chunks
    /// held alone, each span rewritten, and lets those chunks go.
    fn copied_out(&mut self, judged: &[Option<usize>]) {
        let olds: Vec<Arc<String>> = self.buffers.iter().map(Arc::clone).collect();
        for g in 0..self.spans.len() {
            let Some(span) = self.spans.get(g).copied().filter(|span| judged.get(index(span.chunk)).is_some_and(Option::is_none)) else {
                continue;
            };
            let text = olds.get(index(span.chunk)).and_then(|chunk| chunk.get(index(span.from)..index(span.to))).unwrap_or("");
            let moved = self.written(text).unwrap_or_default();
            self.held = self.held.saturating_sub(text.len());
            if let Some(slot) = self.spans.get_mut(g) {
                *slot = moved;
            }
        }
        for ((chunk, charge), _) in self.buffers.iter_mut().zip(&mut self.charged).zip(judged).filter(|(_, taken)| taken.is_none()) {
            (*chunk, *charge) = (Arc::new(String::new()), 0);
        }
    }

    /// Puts its groups in the order of `places`, each the number of a
    /// group. Their texts stay where they are.
    pub(super) fn gather(&mut self, places: &[u32]) {
        self.spans = places.iter().map(|&i| self.spans.get(index(i)).copied().unwrap_or_default()).collect();
    }

    /// Room for `more` groups more. Their texts' room is made as they
    /// come, a chunk at a time.
    pub(super) fn reserve(&mut self, more: usize) {
        self.spans.reserve(more);
    }

    /// Gives back the room no text fills. That is the open chunk's alone,
    /// as every other chunk is full or one text's.
    pub(super) fn shrink(&mut self) {
        self.spans.shrink_to_fit();
        self.buffers.shrink_to_fit();
        self.charged.shrink_to_fit();
        if let (Some(chunk), Some(charge)) = (self.buffers.get_mut(self.open).and_then(Arc::get_mut), self.charged.get_mut(self.open)) {
            chunk.shrink_to_fit();
            self.room = self.room.saturating_sub(*charge).saturating_add(chunk.capacity());
            *charge = chunk.capacity();
        }
    }

    /// Keeps its first `len` groups. The chunks past the last text kept
    /// are let go, and the chunk that holds it ends where it ends.
    pub(super) fn shorten(&mut self, len: usize) {
        if len >= self.spans.len() {
            return;
        }
        self.spans.truncate(len);
        let Some((chunk, to)) = self.spans.iter().map(|span| (span.chunk, span.to)).max() else {
            *self = Chunks::default();
            return;
        };
        self.buffers.truncate(index(chunk).saturating_add(1));
        self.charged.truncate(self.buffers.len());
        // A chunk shared with another lane is left whole.
        if let Some(last) = self.buffers.last_mut().and_then(Arc::get_mut) {
            last.truncate(index(to));
        }
        self.open = self.open.min(self.buffers.len().saturating_sub(1));
        self.held = self.buffers.iter().map(|buffer| buffer.len()).sum();
        self.room = self.charged.iter().sum();
    }

    /// The bytes it holds, of its chunks' room and what tells where each
    /// group's text lies.
    pub(super) fn bytes(&self) -> usize {
        let told = self.spans.capacity().saturating_mul(size_of::<Span>());
        let chunks = self.buffers.capacity().saturating_mul(size_of::<Arc<String>>().saturating_add(size_of::<usize>()));
        self.room.saturating_add(told).saturating_add(chunks)
    }

    /// The bytes of text of the groups at `places`.
    pub(super) fn held_at(&self, places: &[u32]) -> usize {
        let len = |&i: &u32| self.spans.get(index(i)).map_or(0, |span| index(span.to.saturating_sub(span.from)));
        places.iter().map(len).fold(0, usize::saturating_add)
    }

    /// Its texts one after another in one buffer, and where each ends
    /// there, as a column holds them. Texts that lie so in one chunk held
    /// alone are that chunk as it is. Any others are copied once, into a
    /// buffer made with their whole length.
    pub(super) fn joined(mut self) -> (String, Vec<usize>) {
        let follow = |end: u32, span: &Span| (span.from == end).then_some(span.to);
        if self.buffers.len() == 1 && self.spans.iter().try_fold(0_u32, follow).is_some() {
            let end = self.spans.last().map_or(0, |span| index(span.to));
            // A chunk shared with another lane is copied, its texts alone.
            let text = match self.buffers.pop().map(Arc::try_unwrap) {
                Some(Ok(mut text)) => {
                    text.truncate(end);
                    text
                }
                Some(Err(shared)) => shared.get(..end).unwrap_or("").to_owned(),
                None => String::new(),
            };
            return (text, self.spans.iter().map(|span| index(span.to)).collect());
        }
        let whole = self.spans.iter().map(|span| index(span.to.saturating_sub(span.from))).fold(0, usize::saturating_add);
        let (mut text, mut ends) = (String::with_capacity(whole), Vec::with_capacity(self.spans.len()));
        for g in 0..self.spans.len() {
            text.push_str(self.get(g).unwrap_or(""));
            ends.push(text.len());
        }
        (text, ends)
    }
}

// Unit tests that texts stay where they were written (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
