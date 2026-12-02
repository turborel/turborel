//! \[DESIGN\] The sweep of a space's objects that nothing reads any more
//! (RULES.md D1541). It runs after each checkpoint is kept, by the
//! space's claimant alone, so no other writer's objects are ever taken.
//!
//! The manifests read are the space's last and those of the checkpoints
//! it keeps, which every copy of it and every reader as of a checkpoint
//! reads through. The leaves they name, by file and place, are live. A
//! leaf object of the space is kept if it is one of them. A chunk object
//! is kept if a live leaf of its place names it, so memory holds the live
//! leaves' names alone, and the leaves themselves come through the cache.
//! A root is kept if a manifest read names it, and a node if the tree
//! of one does (`nodes.rs`). A manifest is kept if it
//! is the last or a kept checkpoint's, or the first of a copy not yet
//! settled, and a checkpoint's object if the checkpoint is kept.
//!
//! An object of a version given since the sweep began, or held for a sync
//! under way, is never taken, as a manifest may yet name it. A copy names
//! only the objects of its parent's checkpoint it was pinned to, so the
//! parent keeps every one of them, and a copy's sweep takes only its own.
//!
//! The objects it walks past that are live are those its count of the
//! space's history weighs (`history.rs`, RULES.md D2533), so a checkpoint
//! walks the space once for both.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::history::Found;
use super::keys::{self, Kind, parse_tree};
use super::manifest::{Kept, Leaves, Manifest};
use super::nodes::tree_of;
use super::space::Space;
use super::tree::{Ref, leaf_of};
use super::{Shared, fetch_leaf, get_if, list};
use crate::error::Result;

/// The live leaves of a space, by file and place, and its live roots and
/// nodes, by file and version.
#[derive(Default)]
pub(super) struct Live {
    leaves: BTreeMap<(u64, u64), Vec<Ref>>,
    roots: BTreeSet<(u64, u64)>,
}

/// The manifests a sweep reads, the space's last first, and the
/// checkpoints it keeps.
pub(super) struct Read {
    pub(super) durable: Arc<Manifest>,
    pub(super) kept: Vec<Kept>,
    pub(super) manifests: Vec<Manifest>,
}

/// The manifests of `space` a sweep reads, as the module says.
pub(super) fn read_kept(shared: &Shared, space: &Space) -> Result<Read> {
    let (durable, kept) = {
        let live = space.live()?;
        (Arc::clone(&live.durable), live.kept.clone())
    };
    let mut manifests = vec![(*durable).clone()];
    for k in kept.iter().filter(|k| k.seq != durable.seq) {
        let name = keys::manifest(&space.name, k.seq);
        if let Some(bytes) = get_if(shared, &name)? {
            manifests.push(Manifest::decode(&name, &bytes)?);
        }
    }
    Ok(Read { durable, kept, manifests })
}

/// Sweeps `space`, as the module says, and returns the names of the
/// objects of its history it walked past (`history.rs`, RULES.md D2533).
///
/// # Errors
///
/// SQLCODE -915 if the store cannot be read or an object removed; -916 if
/// a manifest or leaf read is damaged.
pub(crate) fn sweep(shared: &Shared, space: &Space) -> Result<Vec<(String, bool)>> {
    let (floor, held) = space.held()?;
    let read = read_kept(shared, space)?;
    let live = live_of(shared, space, &read.manifests)?;
    let mut found = Found::begin(shared, space, &read)?;
    let taken = |ver: u64| ver < floor && !held.contains(&ver);
    for prefix in keys::tree_prefixes(&space.name) {
        for name in list(shared, &prefix)? {
            let Some(object) = parse_tree(&space.name, &name) else { continue };
            if !taken(object.3) {
                continue;
            }
            if is_live(shared, (&live, &space.name), object)? {
                found.note(shared, space, name, object)?;
            } else {
                shared.store.remove(&name)?;
            }
        }
    }
    sweep_records(shared, space, &read)?;
    Ok(found.names)
}

/// Sweeps the manifests and checkpoint objects of `space` that `read`
/// keeps none of, as the module says.
fn sweep_records(shared: &Shared, space: &Space, read: &Read) -> Result<()> {
    let (durable, kept) = (&read.durable, &read.kept);
    let mut seqs: BTreeSet<u64> = kept.iter().map(|k| k.seq).chain([durable.seq]).collect();
    // A copy not yet settled keeps its first manifest (RULES.md D1539).
    let copy = get_if(shared, &keys::marked(&space.name, keys::DESCRIPTOR))?.is_some();
    if copy && get_if(shared, &keys::marked(&space.name, keys::SETTLED))?.is_none() {
        seqs.insert(super::versions::FIRST_SEQ);
    }
    for name in list(shared, &keys::manifests(&space.name))? {
        if keys::seq_of(&name).is_some_and(|seq| seq < durable.seq && !seqs.contains(&seq)) {
            shared.store.remove(&name)?;
        }
    }
    let named: BTreeSet<(u64, u64)> = kept.iter().map(|k| (k.through, k.seq)).collect();
    for name in list(shared, &format!("{}/{}/", space.name, keys::CHECKPOINTS))? {
        if keys::checkpoint_of(&name).is_some_and(|k| !named.contains(&k)) {
            shared.store.remove(&name)?;
        }
    }
    Ok(())
}

/// The live leaves, roots and nodes of `manifests`, of `space`'s own
/// objects.
pub(super) fn live_of(shared: &Shared, space: &Space, manifests: &[Manifest]) -> Result<Live> {
    let mut live = Live::default();
    for entry in manifests.iter().flat_map(|m| m.files.values()) {
        if let Leaves::Rooted(root) = &entry.leaves
            && root.origin.space == space.name
        {
            live.roots.insert((entry.id, root.ver));
        }
        let tree = tree_of(shared, &entry.leaves)?;
        for node in tree.nodes.iter().flatten().flatten().filter(|n| n.origin.space == space.name) {
            live.roots.insert((node.origin.file, node.ver));
        }
        for (place, leaf) in tree.leaves.iter().enumerate() {
            let Some(leaf) = leaf.as_ref().filter(|l| l.origin.space == space.name) else { continue };
            let at = (entry.id, u64::try_from(place).unwrap_or(u64::MAX));
            let refs = live.leaves.entry(at).or_default();
            if !refs.contains(leaf) {
                refs.push(leaf.clone());
            }
        }
    }
    Ok(live)
}

/// Whether the object of `kind` of file `file` at `index` of version `ver`
/// is live, of space `space`.
pub(super) fn is_live(shared: &Shared, (live, space): (&Live, &str), (kind, file, index, ver): (Kind, u64, u64, u64)) -> Result<bool> {
    match kind {
        Kind::Root => Ok(live.roots.contains(&(file, ver))),
        Kind::Leaf => Ok(live.leaves.get(&(file, index)).is_some_and(|refs| refs.iter().any(|r| r.ver == ver))),
        Kind::Chunk => {
            let (leaf, place) = leaf_of(index);
            for r in live.leaves.get(&(file, leaf)).map(Vec::as_slice).unwrap_or_default() {
                let refs = fetch_leaf(shared, r, leaf)?;
                let named = refs.get(place).and_then(Option::as_ref);
                if named.is_some_and(|c| c.ver == ver && c.origin.file == file && c.origin.space == space) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
}
