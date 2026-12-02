//! \[DESIGN\] (RULES.md D1584) An HNSW graph's fingerprint. It is the XXH3
//! of the graph in an order of its own nodes that ignores how they are
//! numbered. Each node is named by its row and its vector's hash, and the
//! nodes are taken in the order of their names. Of each are written its
//! name, its count, its top layer, its vector's bits or its code, and on
//! each layer the names of its neighbours, kept first and then set aside,
//! each run in the order of names. Then come the entry's name, the top
//! layer, and the codec's bytes. Two copies of one fingerprint hold the
//! same graph, whatever ids they gave its nodes, so a search of either
//! finds the same rows.
//!
//! Copies on the members of a replica group do not, in general, hold the
//! same graph. A node's links follow the nodes there when it was
//! inserted. The primary inserts as statements run, beside one another,
//! a build's workers among them (RULES.md D1565), and it inserts and then
//! removes a transaction's rows rolled back. A copy following inserts the
//! rows of each transaction as it commits, and never those rolled back.
//! Maintenance repairs and renumbers each copy as its own tombstones say,
//! and a quantizer is trained on the nodes each copy holds then. So the
//! fingerprint is what a member compares before it searches a part
//! another member cut, and it declines the part when they differ.

use std::hash::Hasher;

use super::Hnsw;
use super::graph::{Graph, NONE};
use crate::error::Result;
use crate::hash::xxhash::Xxh3Hasher;
use crate::sync::read;

/// A node's name, its row and its vector's hash.
type Name = (u64, u64);

impl Graph {
    /// The XXH3 of the graph in the order of its nodes' names.
    pub fn fingerprint(&self) -> u64 {
        let mut nodes: Vec<u32> = (0..u32::try_from(self.len()).unwrap_or(NONE)).collect();
        nodes.sort_by_key(|id| (self.name(*id), *id));
        let mut h = Xxh3Hasher::with_seed(0);
        let mut buf = vec![0.0_f32; self.dims];
        for &id in &nodes {
            self.write_node(&mut h, id, &mut buf);
        }
        let entry = self.entry();
        let (row, hash) = if entry == NONE { (0, 0) } else { self.name(entry) };
        h.write_u64(row);
        h.write_u64(hash);
        h.write_u8(self.top());
        if let Some(codec) = self.codec() {
            let mut bytes = Vec::new();
            codec.write(&mut bytes);
            h.write(&bytes);
        }
        h.finish()
    }

    /// Node `id`'s name.
    fn name(&self, id: u32) -> Name {
        (self.row(id), self.hash(id))
    }

    /// Writes node `id` to `h`, as the module's documentation says, its
    /// vector decoded into `buf` if it keeps no code.
    fn write_node(&self, h: &mut Xxh3Hasher, id: u32, buf: &mut [f32]) {
        let (row, hash) = self.name(id);
        let top = self.level(id).unwrap_or(0);
        h.write_u64(row);
        h.write_u64(hash);
        h.write_u32(self.count_of(id));
        h.write_u8(top);
        match self.code(id) {
            Some(code) => h.write(&code),
            None => self.vector(id, buf).iter().for_each(|x| h.write_u32(x.to_bits())),
        }
        for level in 0..=top {
            let links: Vec<u32> = self.links(id, level).collect();
            let (kept, aside) = links.split_at(self.kept(id, level).unwrap_or(links.len()).min(links.len()));
            for run in [kept, aside] {
                let mut names: Vec<Name> = run.iter().map(|n| self.name(*n)).collect();
                names.sort_unstable();
                h.write_u64(u64::try_from(names.len()).unwrap_or(u64::MAX));
                for (r, v) in names {
                    h.write_u64(r);
                    h.write_u64(v);
                }
            }
        }
    }
}

impl Hnsw {
    /// Its graph's fingerprint (`Graph::fingerprint`).
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn fingerprint(&self) -> Result<u64> {
        let print = read(&self.inner.graph)?.fingerprint();
        // One that lost its primary's deltas is no copy of it (RULES.md D1584).
        Ok(if self.lost() { !print } else { print })
    }
}

impl Hnsw {
    /// \[DESIGN\] (RULES.md D1584) The sequence of the last change of its
    /// graph it logged or applied. Copies that applied the same changes in
    /// order give the same.
    pub fn structure_seq(&self) -> u64 {
        self.inner.seq.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl Hnsw {
    /// \[DESIGN\] (RULES.md D1584) The sequence of the last change of its
    /// graph it logged or applied. Copies that applied the same changes in
    /// order give the same.
    pub fn structure_seq(&self) -> u64 {
        self.inner.seq.load(std::sync::atomic::Ordering::Acquire)
    }
}
