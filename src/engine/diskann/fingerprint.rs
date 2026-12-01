//! \[DESIGN\] (RULES.md D1584) A DiskANN graph's fingerprint. It is the
//! XXH3 of the graph in an order of its nodes that ignores how they are
//! numbered. Each node is named by its row and the XXH3 of its stored
//! vector's bits, and the nodes, free slots left out, are taken in the
//! order of their names. Of each are written its name, its count, whether
//! searches return it, its vector's bits, and the names of its neighbours
//! in the order of names. Then come the medoid's name and the codebook's
//! bytes, which guide the beam search. Two copies of one fingerprint hold
//! the same graph, whatever numbers they gave its nodes.
//!
//! Copies on the members of a replica group do not, in general, hold the
//! same graph. FreshDiskANN's insertion links a node to those its search
//! finds then, so the graph follows the order the rows came in, which
//! differs on the primary, where statements and a build's workers run
//! beside one another and rows rolled back are inserted and then removed,
//! from that of a copy following its log. Consolidation runs as each
//! copy's own tombstones say, and frees numbers each copy reuses. So the
//! fingerprint is what a member compares before it searches a part
//! another member cut, and it declines the part when they differ.

use std::hash::Hasher;
use std::sync::atomic::Ordering;

use super::DiskAnn;
use super::node::Node;
use crate::error::Result;
use crate::hash::xxhash::{Xxh3Hasher, xxh3_64_words};
use crate::sync::{lock_builtin, read};

/// A node's name, its row and the hash of its vector's bits.
type Name = (u64, u64);

impl DiskAnn {
    /// The XXH3 of its graph in the order of its nodes' names.
    ///
    /// # Errors
    ///
    /// The buffer pool's, SQLCODE -916 for a malformed record, and a
    /// poisoned lock.
    pub fn fingerprint(&self) -> Result<u64> {
        let allocated = lock_builtin(&self.inner.alloc).next;
        let mut nodes: Vec<(u32, Node)> = Vec::new();
        for id in 0..allocated {
            let mut node = Node::default();
            self.read_node(id, &mut node)?;
            if !node.free() {
                nodes.push((id, node));
            }
        }
        let ids: Vec<(u32, Name)> = nodes.iter().map(|(id, node)| (*id, name(node))).collect();
        let named = |id: u32| ids.binary_search_by_key(&id, |(at, _)| *at).ok().and_then(|at| ids.get(at)).map(|(_, n)| *n);
        let mut h = Xxh3Hasher::with_seed(0);
        let mut order: Vec<&(u32, Node)> = nodes.iter().collect();
        order.sort_by_key(|(id, node)| (name(node), *id));
        for (_, node) in order {
            let (row, hash) = name(node);
            h.write_u64(row);
            h.write_u64(hash);
            h.write_u32(node.count);
            h.write_u8(u8::from(node.live()));
            node.vector.iter().for_each(|x| h.write_u32(x.to_bits()));
            let mut edges: Vec<Option<Name>> = node.neighbours.iter().map(|to| named(*to)).collect();
            edges.sort_unstable();
            h.write_u64(u64::try_from(edges.len()).unwrap_or(u64::MAX));
            for (r, v) in edges.into_iter().map(|e| e.unwrap_or((u64::MAX, u64::MAX))) {
                h.write_u64(r);
                h.write_u64(v);
            }
        }
        let (row, hash) = named(self.inner.medoid.load(Ordering::Acquire)).unwrap_or((u64::MAX, u64::MAX));
        h.write_u64(row);
        h.write_u64(hash);
        if let Some(codes) = read(&self.inner.book)?.codes.as_ref() {
            h.write(&codes.write());
        }
        Ok(h.finish())
    }
}

/// `node`'s name.
fn name(node: &Node) -> Name {
    let bits: Vec<u64> = node.vector.iter().map(|x| u64::from(x.to_bits())).collect();
    (node.row, xxh3_64_words(&bits, 0))
}

impl DiskAnn {
    /// \[DESIGN\] (RULES.md D1584) The sequence of the last change of its
    /// graph it logged or applied. Copies that applied the same changes in
    /// order give the same.
    pub fn structure_seq(&self) -> u64 {
        self.inner.seq.load(std::sync::atomic::Ordering::Acquire)
    }
}
