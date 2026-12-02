//! Page transfers between nodes, in a run of many groups (RULES.md
//! D1882), a stand-in for cache coherence. A node asks the node of a
//! page's shard for it, and is sent its image, the newest version the
//! shard holds, stamped by the sender's clock. The post loses,
//! duplicates and reorders images. A node keeps an image only if it is
//! newer than the one it holds, so a late or doubled image never takes
//! a page back. A node killed loses what it held.
//!
//! The checks are that every image is a true version of its page, so no
//! page forks, and that no node's page ever goes back to an older
//! version, so none is lost. The real coherence takes this one's place in
//! its own work package, and the run's faults and checks stay.

use std::collections::BTreeMap;

use super::super::{Rng, Weather};
use super::clock::Clocks;
use super::pages::Pages;
use super::post::Post;
use super::txns::{KEYS, Truth};
use crate::history::{Key, Value};

/// A page's image as sent, its group, key and newest version, and the
/// sender's stamp.
#[derive(Debug, Clone, Copy)]
struct Image {
    group: usize,
    key: Key,
    version: Option<(usize, Value)>,
    stamp: u64,
}

/// The pages each node holds, and the images on their way.
pub(super) struct Transfers {
    held: Vec<BTreeMap<Key, (usize, Value)>>,
    post: Post<Image>,
    weather: Weather,
    /// Images kept.
    pub(super) kept: u64,
}

impl Transfers {
    /// The transfers among `nodes` nodes, the post's chances `weather`.
    pub(super) fn new(nodes: usize, weather: Weather) -> Transfers {
        Transfers { held: vec![BTreeMap::new(); nodes], post: Post::default(), weather, kept: 0 }
    }

    /// Node `node` went down, and lost every page it held.
    pub(super) fn down(&mut self, node: usize) {
        self.held[node].clear();
        self.post.lose_to(node);
    }

    /// The post's weather, made reliable as the calm begins.
    pub(super) fn calm(&mut self) {
        self.weather = Weather { drop: 0, duplicate: 0, late: 0, ..self.weather };
    }

    /// One moment. Each node up asks, at `ask` per mille, for a page of a
    /// group at random, and its shard's node sends its image. The images
    /// arrived are checked and kept if newer.
    ///
    /// # Errors
    ///
    /// An image not a true version, a page gone back, or a stamp wrong.
    pub(super) fn moment(
        &mut self,
        rng: &mut Rng,
        (now, ask): (u64, u32),
        (pages, truths): (&Pages, &[Truth]),
        (clocks, up, cut): (&mut Clocks, &[bool], &dyn Fn(usize, usize) -> bool),
    ) -> Result<(), String> {
        for node in (0..up.len()).filter(|n| up[*n]) {
            if !rng.chance(ask) {
                continue;
            }
            let group = rng.index(truths.len());
            let key = u64::try_from(group).unwrap() * KEYS + rng.below(KEYS);
            let Some((owner, version)) = pages.image(group, key) else { continue };
            if !up[owner] || cut(node, owner) {
                continue;
            }
            let stamp = clocks.send(owner, now)?;
            self.post.send(rng, (self.weather, now), (owner, node), Image { group, key, version, stamp });
        }
        for (_, to, image) in self.post.arrivals(now, cut) {
            if up[to] {
                clocks.receive(to, now, image.stamp)?;
                self.arrive(to, image, &truths[image.group])?;
            }
        }
        Ok(())
    }

    /// Node `to` takes `image`, checked against its page's true versions.
    fn arrive(&mut self, to: usize, image: Image, truth: &Truth) -> Result<(), String> {
        let Some((at, value)) = image.version else { return Ok(()) };
        if truth.at(image.key, at) != Some((at, value)) {
            return Err(format!("node {to} was sent page {} as {value} at position {at}, no version of it", image.key));
        }
        let held = self.held[to].get(&image.key).copied();
        if held.is_none_or(|(had, _)| at > had) {
            self.held[to].insert(image.key, (at, value));
            self.kept += 1;
        }
        let now_held = self.held[to].get(&image.key).map(|(had, _)| *had);
        if now_held < held.map(|(had, _)| had) {
            return Err(format!("node {to}'s page {} went back from {held:?} to {now_held:?}", image.key));
        }
        Ok(())
    }
}
