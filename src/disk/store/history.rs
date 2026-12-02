//! \[DESIGN\] The bytes a store keeps of a space's history (RULES.md D2532).
//! They are the bytes of the space's own objects that only its kept
//! checkpoints other than the newest name. That is each such checkpoint's
//! object and manifest, and the chunks, leaves, roots and nodes of every
//! level of a root (RULES.md D1631) of the page versions they read that neither the newest checkpoint nor the space's
//! last manifest reads. Those are the bytes STORAGE.RETAIN_SECONDS, and a
//! copy's pin, keep so a copy can reach back. The newest checkpoint is
//! what recovery needs, so it is no history.
//!
//! Which objects these are changes only as the checkpoints kept change,
//! which is as a checkpoint is recorded, when the sweep has just walked
//! the space (`collect.rs`). A version an older checkpoint and the last
//! manifest both read is read by every manifest between, the newest
//! checkpoint's too, as a version is never written again. So the count is
//! made then, after the sweep, and kept with the space. A read of it is a
//! lock and a copy. A space claimed has none until it is first read,
//! when it is walked once, so an opening that never reads it walks
//! nothing. Each object's size is asked of the store once, as it first
//! becomes history, and kept while it stays.

use std::collections::BTreeMap;

use super::collect::{is_live, live_of};
use super::keys;
use super::manifest::{Kept, Manifest};
use super::space::Space;
use super::{Shared, get_if, list};
use crate::error::Result;

/// \[DESIGN\] The bytes a store keeps of a database's history, its
/// checkpoints kept but the newest (RULES.md D2532).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreHistory {
    /// The bytes of their checkpoint objects and manifests.
    pub checkpoint_bytes: u64,
    /// The bytes of the page versions only they read, the chunks, leaves
    /// and roots behind them.
    pub version_bytes: u64,
}

/// What a space keeps of its history's bytes: each object's size, and
/// their sums, none until counted since it was claimed or since a count
/// failed.
#[derive(Default)]
pub(crate) struct Counted {
    sizes: BTreeMap<String, u64>,
    bytes: Option<StoreHistory>,
}

impl Counted {
    /// The sums, counting them first if they are not.
    pub(crate) fn read(&mut self, shared: &Shared, space: &Space) -> Result<StoreHistory> {
        if let Some(bytes) = self.bytes {
            return Ok(bytes);
        }
        self.recount(shared, space)
    }

    /// Counts them again, as the module says. A count that fails leaves
    /// none, so the next read walks again, and a checkpoint is never
    /// failed by it.
    pub(crate) fn recount(&mut self, shared: &Shared, space: &Space) -> Result<StoreHistory> {
        self.bytes = None;
        let (names, kinds) = history_names(shared, space)?;
        let mut sizes = BTreeMap::new();
        let mut bytes = StoreHistory::default();
        for (name, version) in names.into_iter().zip(kinds) {
            let size = match self.sizes.get(&name) {
                Some(size) => *size,
                None => shared.store.size(&name)?,
            };
            let sum = if version { &mut bytes.version_bytes } else { &mut bytes.checkpoint_bytes };
            *sum = sum.saturating_add(size);
            sizes.insert(name, size);
        }
        self.sizes = sizes;
        self.bytes = Some(bytes);
        Ok(bytes)
    }
}

/// The names of the objects of `space`'s history, and whether each is a
/// page version's, not a checkpoint's.
fn history_names(shared: &Shared, space: &Space) -> Result<(Vec<String>, Vec<bool>)> {
    let (durable, kept) = {
        let live = space.live()?;
        (live.durable.as_ref().clone(), live.kept.clone())
    };
    let newest = kept.iter().map(|k| k.through).max();
    let newest_seq = kept.iter().find(|k| Some(k.through) == newest).map(|k| k.seq).filter(|seq| *seq != durable.seq);
    let old: Vec<Kept> = kept.into_iter().filter(|k| Some(k.through) != newest && k.seq != durable.seq).collect();
    let (mut names, mut kinds) = (Vec::new(), Vec::new());
    if old.is_empty() {
        return Ok((names, kinds));
    }
    let mut present = vec![durable];
    present.extend(manifest_of(shared, space, newest_seq)?);
    let mut all = present.clone();
    for k in &old {
        all.extend(manifest_of(shared, space, Some(k.seq))?);
        names.extend([keys::checkpoint(&space.name, k.through, k.seq), keys::manifest(&space.name, k.seq)]);
        kinds.extend([false, false]);
    }
    let (now, ever) = (live_of(shared, space, &present)?, live_of(shared, space, &all)?);
    for prefix in keys::tree_prefixes(&space.name) {
        for name in list(shared, &prefix)? {
            let Some(object) = keys::parse_tree(&space.name, &name) else { continue };
            if is_live(shared, (&ever, &space.name), object)? && !is_live(shared, (&now, &space.name), object)? {
                names.push(name);
                kinds.push(true);
            }
        }
    }
    Ok((names, kinds))
}

/// Manifest `seq` of `space`, if one is asked for and it is there.
fn manifest_of(shared: &Shared, space: &Space, seq: Option<u64>) -> Result<Option<Manifest>> {
    let Some(seq) = seq else { return Ok(None) };
    let name = keys::manifest(&space.name, seq);
    get_if(shared, &name)?.map(|bytes| Manifest::decode(&name, &bytes)).transpose()
}
