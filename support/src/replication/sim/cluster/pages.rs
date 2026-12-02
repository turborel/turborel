//! A stand-in for the page service, in a run of many groups (RULES.md
//! D1882). Each group's keys are its pages, split in shards by runs of
//! keys, each shard on a node. A shard follows its group's committed log,
//! keeping every version of its pages, and now and then writes what it
//! holds to the store (`store.rs`). A page is asked for at a position,
//! and the shard answers the newest version at or before it, or that it
//! has not reached it. A shard is lost when its node is killed, or by
//! itself at random, and is made again from its newest object in the
//! store and the log after it.
//!
//! The checks are that every answer is the page's true version at the
//! position asked (`txns.rs`), and that once the calm has let every shard
//! back, each holds its pages' newest versions. The real page service
//! takes this one's place in its own work package, and the run's faults
//! and checks stay.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::super::Rng;
use super::store::SimStore;
use super::txns::{KEYS, Truth};
use crate::history::{Key, Value};

/// The positions of its log a shard applies in a moment, so a shard made
/// again catches up over some moments.
const APPLY: usize = 8;
/// The digits of a position in an object's name, so names sort by it.
const DIGITS: usize = 12;

/// One shard.
#[derive(Debug, Clone)]
struct Shard {
    group: usize,
    keys: (Key, Key),
    node: usize,
    up: bool,
    applied: usize,
    /// Each page's versions, as the position that wrote it and the value.
    pages: BTreeMap<Key, Vec<(usize, Value)>>,
}

impl Shard {
    /// Its objects' names begin so.
    fn prefix(&self) -> String {
        format!("pages/g{}/k{}/", self.group, self.keys.0)
    }

    /// Lost, as its node or process was.
    fn lose(&mut self) {
        self.up = false;
        self.applied = 0;
        self.pages.clear();
    }

    /// What it holds, as an object's bytes.
    fn encode(&self) -> Vec<u8> {
        let mut text = self.applied.to_string();
        for (key, versions) in &self.pages {
            for (at, value) in versions {
                let _ = write!(text, " {key}:{at}:{value}");
            }
        }
        text.into_bytes()
    }

    /// Made again from an object's bytes.
    fn decode(&mut self, bytes: &[u8]) -> Option<()> {
        let text = String::from_utf8_lossy(bytes);
        let mut parts = text.split(' ');
        self.applied = parts.next()?.parse().ok()?;
        for part in parts {
            let mut fields = part.split(':').map(str::parse::<u64>);
            let (key, at, value) = (fields.next()?.ok()?, fields.next()?.ok()?, fields.next()?.ok()?);
            self.pages.entry(key).or_default().push((usize::try_from(at).ok()?, value));
        }
        Some(())
    }
}

/// The page service's stand-in.
pub(super) struct Pages {
    shards: Vec<Shard>,
    /// Pages asked for and answered.
    pub(super) served: u64,
    /// Shards lost.
    pub(super) losses: u64,
    /// Shards made again from the store.
    pub(super) remade: u64,
}

/// The chances of the page service, per mille a moment.
#[derive(Debug, Clone, Copy)]
pub(super) struct Chances {
    /// That a shard is lost by itself, while faulty.
    pub(super) loss: u32,
    /// That a shard writes what it holds to the store.
    pub(super) save: u32,
    /// That a group's page is asked for.
    pub(super) ask: u32,
}

impl Pages {
    /// `per_group` shards of each of `groups` groups, each on a node at
    /// random of `nodes`.
    pub(super) fn new(rng: &mut Rng, (groups, per_group, nodes): (usize, u64, usize)) -> Pages {
        let width = KEYS.div_ceil(per_group.max(1));
        let mut shards = Vec::new();
        for group in 0..groups {
            let base = u64::try_from(group).unwrap() * KEYS;
            for first in (0..KEYS).step_by(usize::try_from(width).unwrap()) {
                let keys = (base + first, base + (first + width).min(KEYS));
                let node = rng.index(nodes);
                shards.push(Shard { group, keys, node, up: true, applied: 0, pages: BTreeMap::new() });
            }
        }
        Pages { shards, served: 0, losses: 0, remade: 0 }
    }

    /// One moment. Shards whose nodes are down are lost, those lost come
    /// back from the store, and each up follows its log, saves now and
    /// then, and answers pages asked.
    ///
    /// # Errors
    ///
    /// An answer not the true one.
    pub(super) fn moment(
        &mut self,
        rng: &mut Rng,
        (truths, up): (&[Truth], &[bool]),
        store: &mut SimStore,
        (chances, faulty): (Chances, bool),
    ) -> Result<(), String> {
        for shard in &mut self.shards {
            let lost = !up[shard.node] || (faulty && rng.chance(chances.loss));
            if shard.up && lost {
                shard.lose();
                self.losses += 1;
            }
            if !shard.up && up[shard.node] {
                self.remade += u64::from(remake(shard, store));
            }
            if !shard.up {
                continue;
            }
            follow(shard, &truths[shard.group]);
            if rng.chance(chances.save) {
                let name = format!("{}{:0width$}", shard.prefix(), shard.applied, width = DIGITS);
                // A save the store refused is made again later, and the
                // shard is made from an older one if lost meanwhile.
                let _refused = store.put(&name, &shard.encode(), faulty);
            }
        }
        for (group, truth) in truths.iter().enumerate() {
            if rng.chance(chances.ask) {
                let key = u64::try_from(group).unwrap() * KEYS + rng.below(KEYS);
                let at = rng.index(truth.len() + 1);
                self.ask(truth, (group, key), at)?;
            }
        }
        Ok(())
    }

    /// The node of page `key` of `group`'s shard, and the page's newest
    /// version the shard holds, if the shard is up.
    pub(super) fn image(&self, group: usize, key: Key) -> Option<(usize, Option<(usize, Value)>)> {
        let shard = self.shards.iter().find(|s| s.group == group && s.keys.0 <= key && key < s.keys.1 && s.up)?;
        Some((shard.node, shard.pages.get(&key).and_then(|v| v.last()).copied()))
    }

    /// Page `key` of `group` asked for at position `at`, its answer checked.
    fn ask(&mut self, truth: &Truth, (group, key): (usize, Key), at: usize) -> Result<(), String> {
        let shard = self.shards.iter().find(|s| s.group == group && s.keys.0 <= key && key < s.keys.1);
        let Some(shard) = shard.filter(|s| s.up && s.applied >= at) else { return Ok(()) };
        let versions = shard.pages.get(&key).map_or(&[][..], Vec::as_slice);
        let answer = versions.iter().rev().find(|(p, _)| *p <= at).copied();
        let true_one = truth.at(key, at);
        if answer != true_one {
            return Err(format!("group {group}'s page {key} at position {at} was served as {answer:?}, not {true_one:?}"));
        }
        self.served += 1;
        Ok(())
    }

    /// The check at the end. Every shard is up and holds its pages' newest
    /// versions.
    ///
    /// # Errors
    ///
    /// A shard down, behind, or holding another version.
    pub(super) fn finish(&self, truths: &[Truth]) -> Result<(), String> {
        for shard in &self.shards {
            let truth = &truths[shard.group];
            if !shard.up || shard.applied != truth.len() {
                return Err(format!("a shard of group {} is up {} at {} of {}", shard.group, shard.up, shard.applied, truth.len()));
            }
            for key in shard.keys.0..shard.keys.1 {
                let held = shard.pages.get(&key).and_then(|v| v.last()).copied();
                if held != truth.at(key, truth.len()) {
                    return Err(format!("group {}'s page {key} holds {held:?} at the end", shard.group));
                }
            }
        }
        Ok(())
    }
}

/// Makes `shard` again from its newest object, or empty if it has none.
/// It gives whether it could.
fn remake(shard: &mut Shard, store: &mut SimStore) -> bool {
    let Ok(newest) = store.newest(&shard.prefix()) else { return false };
    shard.pages.clear();
    shard.applied = 0;
    if let Some((_, bytes)) = newest
        && shard.decode(&bytes).is_none()
    {
        shard.lose();
        return false;
    }
    shard.up = true;
    true
}

/// `shard` applies up to `APPLY` positions of its group's log.
fn follow(shard: &mut Shard, truth: &Truth) {
    let to = truth.len().min(shard.applied + APPLY);
    for at in shard.applied..to {
        for &(key, value) in truth.writes[at].iter().filter(|(k, _)| shard.keys.0 <= *k && *k < shard.keys.1) {
            shard.pages.entry(key).or_default().push((at + 1, value));
        }
    }
    shard.applied = to;
}
