//! \[DESIGN\] (RULES.md D1411) A table that merges a wave with its new
//! groups' texts in the chunks of the wave's Mades, shared, not copied,
//! and its groups frozen, each chunk settled. A chunk is kept shared where the
//! partitions that share it take at least half its room, else copied
//! out.

use super::super::GroupTable;
use super::Made;

impl GroupTable {
    /// Merges from then on with its new groups' texts in the chunks they
    /// lie in, shared (`Chunks::extend_shared`).
    pub(in crate::exec) fn share_texts(&mut self) {
        self.shares = true;
    }
}

impl Made {
    /// Gives `each` the address of every chunk its keys' texts lie in.
    pub(in crate::exec) fn chunks(&self, each: &mut impl FnMut(usize)) {
        self.keys.chunks(each);
    }

    /// Gives `each` every chunk its keys' texts lie in, by its address,
    /// with its room and the octets of its groups' texts there.
    pub(in crate::exec) fn chunk_octets(&self, each: &mut impl FnMut(usize, usize, usize)) {
        self.keys.chunk_octets(each);
    }

    /// Settles each chunk of its keys as `judge` says, told its address
    /// and its room. It is copied out, or kept and charged its share
    /// (`Chunks::settle`).
    pub(in crate::exec) fn settle(&mut self, judge: &impl Fn(usize, usize) -> Option<usize>) {
        self.keys.settle(judge);
    }
}
