//! \[DESIGN\] (RULES.md D1411) The text chunks a table's keys share with
//! the Mades of a wave, counted and settled lane by lane (`texts.rs`).

use super::{Data, Keys};

impl Keys {
    /// Gives `each` the address of every chunk its lanes of texts hold,
    /// shared or not.
    pub(in crate::exec) fn chunks(&self, each: &mut impl FnMut(usize)) {
        for lane in &self.lanes {
            if let Data::Texts(texts) = &lane.data {
                texts.addresses(each);
            }
        }
    }

    /// Gives `each` every chunk of its lanes, by its address, with its
    /// room and the octets of its groups' texts there
    /// (`Chunks::chunk_octets`).
    pub(in crate::exec) fn chunk_octets(&self, each: &mut impl FnMut(usize, usize, usize)) {
        for lane in &self.lanes {
            if let Data::Texts(texts) = &lane.data {
                texts.chunk_octets(each);
            }
        }
    }

    /// Copies the texts of every chunk of its lanes that `keep` does not
    /// keep, told its address and its room (`Chunks::settle`).
    pub(in crate::exec) fn settle(&mut self, keep: &impl Fn(usize, usize) -> bool) {
        for lane in &mut self.lanes {
            if let Data::Texts(texts) = &mut lane.data {
                texts.settle(keep);
            }
        }
    }
}
