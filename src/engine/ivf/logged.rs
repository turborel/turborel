//! \[DESIGN\] (RULES.md D1580) What an IVF index trained, as the log holds
//! it. Training samples the live entries in the order its lists hold them,
//! and that order follows the order the entries came in. The copies of one
//! index on the members of a replica group take their entries in orders of
//! their own, so they would train apart. Only the primary's copy trains. It
//! logs the centroids it trained, and its quantizer's codec if it has one,
//! in a record of their own (`Change::Trained`). A copy following a log
//! trains nothing of its own. It takes each such record in log order, and
//! writes its lists anew of its live entries, each in the list of the
//! logged centroid nearest its stored vector. That is the list an insert
//! chooses, so every copy then holds the same rows in each list, whatever
//! order they came in. Recovery takes the record as a copy following does.
//!
//! The probes it measured as it trained, the least that meet each target
//! accuracy (`calibrate.rs`), are logged with them, so every copy probes
//! alike.
//!
//! The state logged is a count u32 of the centroids' floats, each float's
//! bits u32, a codec u8, 1 for one and then its bytes as its quantizer
//! writes them, 0 for none, and a count u32 of probes, 0 or 100, each a
//! u32, the least probes of accuracy 1 to 100 percent in turn. Integers
//! are little-endian, and bytes are a length u32 and the bytes.
//!
//! Its fingerprint is the XXH3 of that state. Two copies of one fingerprint
//! and one log place every row alike, so a member of a replica group
//! searches a part of the lists another member cut only when the
//! fingerprints agree (RULES.md D1584).

use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Release};

use super::calibrate::ACCURACIES;
use super::open::free_state;
use super::train::{Probes, Source};
use super::{Centres, F32_BYTES, Ivf, MAX_LISTS, Shape, contended};
use crate::bytes::{Put, Reader};
use crate::engine::hnsw::{Codec, Quantizer, TRIES};
use crate::error::Result;
use crate::hash::xxhash::xxh3_64;
use crate::sync::{read, write};

impl Ivf {
    /// Sets whether it follows a log another replica writes. Following, it
    /// trains nothing of its own.
    pub fn follow(&self, following: bool) {
        self.inner.following.store(following, Release);
    }

    /// The state it trained of its own that the log does not hold yet, if
    /// any, with its generation. A copy following trains none.
    pub fn trained(&self) -> Option<(u64, Vec<u8>)> {
        let inner = &*self.inner;
        let state = read(&inner.state).ok()?;
        let unlogged = state.generation != inner.logged.load(Acquire);
        (unlogged && !inner.following.load(Acquire)).then(|| (state.generation, state_bytes(&state.shape)))
    }

    /// The state the log holds of it, given it or logged of it, for an
    /// index rebuilt in its place to take. None untrained, or for a state
    /// not yet logged.
    pub fn carried(&self) -> Option<Vec<u8>> {
        let inner = &*self.inner;
        let state = read(&inner.state).ok()?;
        let held = state.generation == inner.logged.load(Acquire) || inner.following.load(Acquire);
        (held && !state.shape.centroids.is_empty()).then(|| state_bytes(&state.shape))
    }

    /// Whether a state it trained is not yet logged.
    pub(super) fn unlogged(&self) -> bool {
        let inner = &*self.inner;
        let generation = read(&inner.state).map_or(0, |state| state.generation);
        generation != inner.logged.load(Acquire) && !inner.following.load(Acquire)
    }

    /// The log holds the state of `generation` that `trained` gave.
    pub fn logged(&self, generation: u64) {
        self.inner.logged.fetch_max(generation, Release);
    }

    /// Takes `bytes`, a state its primary's copy trained, in place of its
    /// own. Its lists are written anew of its live entries, each in the
    /// list of the centroid nearest its stored vector.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 for a malformed state, or one of a quantizer it does
    /// not have. -910 if maintenance kept replacing its state meanwhile.
    /// The buffer pool's; the codec's.
    pub fn train_as(&self, bytes: &[u8]) -> Result<()> {
        let inner = &*self.inner;
        let ((centroids, codec), probes) = state_of(bytes, inner.dims, inner.quantizer.as_ref())?;
        for _ in 0..TRIES {
            let (old, changes) = {
                let state = read(&inner.state)?;
                (Arc::clone(&state.shape), state.changes)
            };
            let codec = same_codec(&old, codec.as_ref());
            let mut built = self.rebuild((centroids.clone(), codec), &Source::Lists(&old), Probes::Given(probes.clone()))?;
            built.target = inner.target_lists(built.live);
            let mut state = write(&inner.state)?;
            if state.changes != changes || !Arc::ptr_eq(&state.shape, &old) {
                drop(state);
                // Unpublished; a failed free leaks pages only.
                let _ = free_state(&inner.pool, inner.file, &built);
                continue;
            }
            self.swap(&mut state, built)?;
            inner.logged.store(state.generation, Release);
            return Ok(());
        }
        Err(contended())
    }

    /// The XXH3 of its trained state, as it would be logged.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn fingerprint(&self) -> Result<u64> {
        let shape = self.snapshot()?;
        Ok(*shape.fingerprint.get_or_init(|| fingerprint_of(&shape)))
    }
}

/// The XXH3 of `shape`'s trained state.
pub(super) fn fingerprint_of(shape: &Shape) -> u64 {
    xxh3_64(&state_bytes(shape))
}

/// The codec `logged`, or `old`'s if the two write the same bytes, so the
/// entries `old` holds keep their codes.
fn same_codec(old: &Shape, logged: Option<&Arc<dyn Codec>>) -> Option<Arc<dyn Codec>> {
    let bytes = |codec: &Arc<dyn Codec>| {
        let mut out = Vec::new();
        codec.write(&mut out);
        out
    };
    match (old.codec.as_ref(), logged) {
        (Some(mine), Some(theirs)) => Some(if bytes(mine) == bytes(theirs) { Arc::clone(mine) } else { Arc::clone(theirs) }),
        (Some(_), None) | (None, _) => logged.cloned(),
    }
}

/// The state of `shape` as the log holds it.
pub(super) fn state_bytes(shape: &Shape) -> Vec<u8> {
    let mut out = Vec::with_capacity(shape.centroids.len().saturating_mul(F32_BYTES).saturating_add(F32_BYTES));
    out.put_u32(u32::try_from(shape.centroids.len()).unwrap_or(u32::MAX));
    for x in &shape.centroids {
        out.put_u32(x.to_bits());
    }
    match &shape.codec {
        Some(codec) => {
            let mut bytes = Vec::new();
            codec.write(&mut bytes);
            out.put_u8(1);
            out.put_bytes(&bytes);
        }
        None => out.put_u8(0),
    }
    out.put_u32(u32::try_from(shape.probes.len()).unwrap_or(u32::MAX));
    for p in &shape.probes {
        out.put_u32(*p);
    }
    out
}

/// The centroids, codec and probes of `bytes`, a state of an index of
/// `dims` dimensions and `quantizer`, as `state_bytes` wrote it.
///
/// # Errors
///
/// SQLCODE -916 if they are cut short or run on, their floats are no
/// whole count of centroids or more than `MAX_LISTS`, their codec is
/// unknown or of no quantizer the index has, or their probes are neither
/// none nor one for each accuracy, each of 1 to its lists. The
/// quantizer's.
pub(super) fn state_of(bytes: &[u8], dims: usize, quantizer: Option<&Arc<dyn Quantizer>>) -> Result<(Centres, Vec<u32>)> {
    let mut r = Reader::new(bytes, "an IVF index's trained state");
    let floats = usize::try_from(r.u32()?).map_err(|_| r.corrupt("its centroids are too many"))?;
    let lists = floats.checked_div(dims).filter(|n| floats.checked_rem(dims) == Some(0) && *n <= MAX_LISTS);
    if lists.is_none() {
        return Err(r.corrupt("its floats are no whole count of centroids, or too many"));
    }
    let length = floats.checked_mul(F32_BYTES).ok_or_else(|| r.corrupt("its centroids are too many"))?;
    let raw = r.take(length)?;
    let centroids = raw.as_chunks::<F32_BYTES>().0.iter().map(|b| f32::from_bits(u32::from_le_bytes(*b))).collect();
    let codec = match (r.u8()?, quantizer) {
        (0, _) => None,
        (1, Some(quantizer)) => Some(quantizer.read(r.bytes()?, dims)?),
        (_, _) => return Err(r.corrupt("its codec is unknown, or of no quantizer the index has")),
    };
    let count = usize::try_from(r.u32()?).ok().filter(|n| *n == 0 || *n == ACCURACIES);
    let count = count.ok_or_else(|| r.corrupt("its probes are not one for each accuracy"))?;
    let most = lists.unwrap_or(0).max(1);
    let probes = (0..count).map(|_| r.u32()).collect::<Result<Vec<u32>>>()?;
    if probes.iter().any(|p| *p == 0 || usize::try_from(*p).ok().is_none_or(|p| p > most)) {
        return Err(r.corrupt("its probes are none, or more than its lists"));
    }
    r.finish()?;
    Ok(((centroids, codec), probes))
}
