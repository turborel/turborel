//! Unit tests of a wave's merge in two passes: the groups are those of
//! a merge that copies every text, the chunks kept shared are at most
//! twice the texts the tables take of them, and partitions that hold
//! shared chunks are written to the spill and read back whole (RULES.md
//! D1411).

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError};

use super::super::PARTS;
use super::super::wide::{Kept, Merging};
use super::{Shared, Sharing};
use crate::exec::table::{GroupTable, Key, Made, Seed, hash_values, narrow};
use crate::functions::Registry;
use crate::logical::AggCall;
use crate::value::Value;

/// COUNT(*), the one set function of the tables below.
fn count() -> Vec<AggCall> {
    let func = Registry::with_set_functions().aggregate("COUNT").unwrap();
    let result = func.0.result_type(None).unwrap();
    vec![AggCall { func, arg: None, distinct: false, result, filter: None, distribution: None, label: "COUNT".to_owned() }]
}

/// A morsel's groups of the texts `keys`, a row each, numbered from
/// `first`, frozen by partition.
fn morsel(keys: &[String], first: u64, seed: &Seed) -> Arc<Made> {
    let mut table = GroupTable::with_room(1, &count(), seed, 0);
    for (n, key) in (first..).zip(keys) {
        let key = [Value::Char(key.as_str().into())];
        let g = table.found_or_made(hash_values(seed, &key), Key::Values(&key), n);
        table.merge_written(g, (n, &[1_i128.to_le_bytes().to_vec()])).unwrap();
    }
    Arc::new(table.made(PARTS, &[]).unwrap())
}

/// The morsels of a wave: each holds 600 texts that every morsel holds,
/// and texts of its own, `own` of them, so the chunks of the first are
/// mostly new to the partitions and those of the rest mostly not.
fn wave(own: usize, seed: &Seed) -> Vec<Arc<Made>> {
    let morsel_of = |m: usize| {
        let mut keys: Vec<String> = (0_usize..600).map(|k| format!("a text every morsel holds {k}")).collect();
        keys.extend((0..own).map(|k| format!("a text of morsel {m} alone, {k}")));
        morsel(&keys, u64::try_from(m.saturating_mul(10_000)).unwrap(), seed)
    };
    (0..6).map(morsel_of).collect()
}

/// The wave merged into fresh partitions as `sharing` says, each
/// partition's groups frozen and settled: those groups, and the shared
/// state.
fn merged(wave: &[Arc<Made>], sharing: Sharing, seed: &Seed) -> (Vec<Made>, Shared) {
    let shared = Shared::of(wave, sharing);
    for p in 0..PARTS {
        let mut table = GroupTable::new(1, &count(), seed, usize::MAX);
        if sharing.shares() {
            table.share_texts();
        }
        for made in wave {
            table.absorb(made, p).unwrap();
        }
        let kept = Merging::Table(Box::new(table)).frozen().unwrap();
        shared.count(&kept);
        *shared.merged[p].lock().unwrap_or_else(PoisonError::into_inner) = Some(kept);
    }
    let made = |p: usize| match shared.taken(p).unwrap() {
        Kept::Table(made) => made,
        Kept::Wide(_) => panic!("partition {p} went wide"),
    };
    ((0..PARTS).map(made).collect(), shared)
}

/// The groups of `mades`, with their first rows, sorted.
fn groups(mades: Vec<Made>, seed: &Seed) -> Vec<String> {
    let finished = |made: Made| GroupTable::thawed(made, &count(), seed).unwrap().finished().unwrap();
    let mut rows: Vec<String> = mades.into_iter().flat_map(finished).map(|(first, row)| format!("{first} {row:?}")).collect();
    rows.sort();
    rows
}

/// Each chunk of the wave's Mades that `mades` hold texts in: its room,
/// and the octets of the texts they hold there.
fn held(mades: &[Made], shared: &Shared) -> BTreeMap<usize, (usize, usize)> {
    let mut held = BTreeMap::new();
    for made in mades {
        made.chunk_octets(&mut |at, room, octets| {
            if shared.chunks.binary_search(&at).is_ok() && octets > 0 {
                let (_, sum) = held.entry(at).or_insert((room, 0_usize));
                *sum = sum.saturating_add(octets);
            }
        });
    }
    held
}

/// Verifies: [DESIGN] (RULES.md D1411) a wave merged with its texts
/// shared gives the groups, their first rows and their counts that one
/// merge copying every text gives, whether every chunk is kept shared or
/// those its partitions take at least half of. Of the second, the chunks
/// kept are each at most twice the texts the partitions hold there, of a
/// wave of morsels mostly of texts every morsel holds; and some chunk is
/// kept, of the first morsel, whose texts are all new. Kept every one,
/// the chunks of the later morsels are held for the few texts of their
/// own, past that bound.
#[test]
fn shared_texts_give_the_groups_and_keep_no_chunk_past_twice_its_texts() {
    let seed = Seed::fixed(0x5EED);
    for own in [40, 2000] {
        let wave = wave(own, &seed);
        let (copied, _) = merged(&wave, Sharing::Off, &seed);
        let expected = groups(copied, &seed);
        assert_eq!(expected.len(), 600_usize.saturating_add(own.saturating_mul(6)));
        let (every, all) = merged(&wave, Sharing::Every, &seed);
        let (bound, some) = merged(&wave, Sharing::Bound, &seed);
        let kept = held(&bound, &some);
        assert!(!kept.is_empty(), "the first morsel's chunks are kept");
        for (room, octets) in kept.values() {
            assert!(octets.saturating_mul(2) >= *room, "a chunk of {room} bytes kept for {octets} octets");
        }
        let past = held(&every, &all).values().filter(|(room, octets)| octets.saturating_mul(2) < *room).count();
        assert!(past > 0 || own > 600, "kept every one, the later morsels' chunks pass the bound");
        assert_eq!(groups(every, &seed), expected, "every chunk kept, {own} texts a morsel's own");
        assert_eq!(groups(bound, &seed), expected, "the chunks bound, {own} texts a morsel's own");
    }
}

/// Verifies: [DESIGN] (RULES.md D1411) partitions whose tables hold the
/// chunks of a wave shared, frozen, are written to the spill in pieces
/// and read back with every group, its first row and its count as they
/// were, and thawed and merged again with a second wave give the groups
/// that copying every text gives.
#[test]
fn partitions_holding_shared_chunks_are_spilled_read_back_and_merged_again() {
    let seed = Seed::fixed(0x5EED);
    let (first, second) = (wave(300, &seed), wave(50, &seed));
    let (mades, _) = merged(&first, Sharing::Every, &seed);
    let (mut back, mut again, mut copied) = (Vec::new(), Vec::new(), Vec::new());
    for (p, frozen) in mades.into_iter().enumerate() {
        let mut read = GroupTable::new(1, &count(), &seed, usize::MAX);
        let places: Vec<u32> = (0..frozen.len()).map(narrow).collect();
        for piece in places.chunks(37) {
            let mut record = Vec::new();
            assert!(frozen.put_groups(piece, &mut record));
            read.absorb_whole(&Made::read(&record, &count()).unwrap()).unwrap();
        }
        back.push(read.frozen().unwrap());
        let mut thawed = GroupTable::thawed(frozen, &count(), &seed).unwrap();
        thawed.share_texts();
        let mut plain = GroupTable::new(1, &count(), &seed, usize::MAX);
        for made in first.iter().chain(&second) {
            plain.absorb(made, p).unwrap();
        }
        for made in &second {
            thawed.absorb(made, p).unwrap();
        }
        let mut settled = thawed.frozen().unwrap();
        settled.settle(&|_, _| None);
        again.push(settled);
        copied.push(plain.frozen().unwrap());
    }
    let expected = groups(copied, &seed);
    assert_eq!(groups(again, &seed), expected, "thawed, merged again and settled");
    let (plain, _) = merged(&first, Sharing::Off, &seed);
    assert_eq!(groups(back, &seed), groups(plain, &seed), "read back from the spill");
}

/// Verifies: [DESIGN] (RULES.md D1411) a chunk's texts are summed over
/// every partition before it is judged: a chunk each partition takes a
/// small part of is kept where all of them together take half of it,
/// and copied out where they take less.
#[test]
fn a_chunk_is_judged_by_what_every_partition_takes_of_it() {
    let seed = Seed::fixed(0x5EED);
    let wave = wave(2000, &seed);
    let shared = Shared::of(&wave, Sharing::Bound);
    let (at, room) = (shared.chunks.first().copied().unwrap(), 1000);
    let half = shared.octets.first().unwrap();
    assert_eq!(shared.judged(at, room), None, "nothing taken yet");
    half.fetch_add(499, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(shared.judged(at, room), None, "less than half taken");
    half.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(shared.judged(at, room), Some(500), "half taken");
    assert_eq!(shared.judged(usize::MAX, room), Some(0), "a chunk of no Made of the wave is kept as it is");
}
