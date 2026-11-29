//! \[DESIGN\] (RULES.md D1411) A table that merges a wave with its new
//! groups' texts in the chunks of the wave's Mades, shared, not copied,
//! until each chunk is settled: kept shared where the tables that share
//! it take at least half its room, else copied out.

use super::super::GroupTable;
use super::Made;

impl GroupTable {
    /// Merges from now on with its new groups' texts in the chunks they
    /// lie in, shared (`Chunks::extend_shared`).
    pub(in crate::exec) fn share_texts(&mut self) {
        self.shares = true;
    }

    /// Gives `each` every chunk its keys' texts lie in, by its address,
    /// with its room and the octets of its groups' texts there.
    pub(in crate::exec) fn chunk_octets(&self, each: &mut impl FnMut(usize, usize, usize)) {
        self.keys.chunk_octets(each);
    }

    /// Copies out the texts of every chunk of its keys that `keep` does
    /// not keep, told its address and its room, and merges from now
    /// on with each new text copied.
    pub(in crate::exec) fn settle(&mut self, keep: &impl Fn(usize, usize) -> bool) {
        self.keys.settle(keep);
        self.shares = false;
    }
}

impl Made {
    /// Gives `each` the address of every chunk its keys' texts lie in.
    pub(in crate::exec) fn chunks(&self, each: &mut impl FnMut(usize)) {
        self.keys.chunks(each);
    }
}
