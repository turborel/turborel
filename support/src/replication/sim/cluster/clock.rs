//! The nodes' clocks in a run of many groups (RULES.md D1881). Each node's
//! clock reads the run's time plus an offset of its own, which the seed
//! moves now and then, up to the maximum offset and past it. Its replicas
//! tick faster or slower with it. Over it each node keeps a hybrid clock,
//! a stand-in for the one the commit timestamps will come from: a stamp's
//! wall part is the larger of the node's reading and every stamp it has
//! received, its logical part counting events within one wall reading
//! (S. Kulkarni, M. Demirbas and others, "Logical Physical Clocks",
//! OPODIS 2014). Every message between nodes carries a stamp.
//!
//! Nodes send each other their readings by post. A reading received
//! bounds the two clocks' difference, as the post's delay is bounded. A
//! node that finds itself certainly past the maximum offset from a
//! majority of the others stops serving until it is not. The checks are
//! that every node's stamps grow, that a stamp received is below the
//! receiver's next, that a node never judges another past the offset
//! unless it is, and that once the calm has set the clocks right no node
//! is left stopped.

use std::collections::BTreeSet;

use super::super::{Rng, Weather};
use super::post::Post;

/// The bits of a hybrid stamp below its wall reading, for its logical
/// count. The commit timestamp keeps the same split, so a stamp orders as
/// one integer and sixteen bits count the events of one wall reading.
const LOGICAL_BITS: u32 = 16;
/// Milliseconds a moment stands for, so offsets are in moments too.
const MS_PER_MOMENT: i64 = 1;

/// A reading sent to another node, with the sender's true offset as sent,
/// which only the checks read.
#[derive(Debug, Clone, Copy)]
struct Reading {
    physical: i64,
    stamp: u64,
    offset: i64,
}

/// The clocks of every node.
#[derive(Debug)]
pub(super) struct Clocks {
    offsets: Vec<i64>,
    stamps: Vec<u64>,
    far: Vec<BTreeSet<usize>>,
    stopped: Vec<bool>,
    max_offset: i64,
    /// The most moments the post takes, which bounds a reading's age.
    delay: u64,
    post: Post<Reading>,
    /// Times a node stopped serving.
    pub(super) stops: u64,
}

impl Clocks {
    /// The clocks of `nodes` nodes, their offsets within half of
    /// `max_offset` milliseconds at first, their readings posted with up to
    /// `delay` moments' delay.
    pub(super) fn new(rng: &mut Rng, nodes: usize, max_offset: u64, delay: u64) -> Clocks {
        let max_offset = i64::try_from(max_offset).unwrap();
        let offsets = (0..nodes).map(|_| spread(rng, max_offset / 2)).collect();
        Clocks {
            offsets,
            stamps: vec![0; nodes],
            far: vec![BTreeSet::new(); nodes],
            stopped: vec![false; nodes],
            max_offset,
            delay,
            post: Post::default(),
            stops: 0,
        }
    }

    /// Node `node`'s clock read at moment `now`.
    fn physical(&self, node: usize, now: u64) -> i64 {
        i64::try_from(now).unwrap() * MS_PER_MOMENT + self.offsets[node]
    }

    /// Moves node `node`'s clock to an offset at random, past the maximum
    /// if `past`. It gives the node's new tick period as a share of
    /// `period`, a clock ahead ticking faster.
    pub(super) fn skew(&mut self, rng: &mut Rng, node: usize, (past, period): (bool, u64)) -> u64 {
        let bound = if past { self.max_offset * 3 } else { self.max_offset / 2 };
        self.offsets[node] = spread(rng, bound);
        let faster = u64::from(self.offsets[node] > self.max_offset / 2);
        let slower = u64::from(self.offsets[node] < -self.max_offset / 2);
        period + slower - faster.min(period.saturating_sub(1))
    }

    /// Every clock set within half the maximum offset again, as the calm
    /// begins.
    pub(super) fn set_right(&mut self) {
        let half = self.max_offset / 2;
        for offset in &mut self.offsets {
            *offset = (*offset).clamp(-half, half);
        }
    }

    /// Whether node `node` has stopped serving.
    pub(super) fn stopped(&self, node: usize) -> bool {
        self.stopped[node]
    }

    /// A stamp of node `node` at `now`, for a message it sends.
    ///
    /// # Errors
    ///
    /// A stamp not above the node's last.
    pub(super) fn send(&mut self, node: usize, now: u64) -> Result<u64, String> {
        self.advance(node, now, 0)
    }

    /// Node `node` received a message stamped `stamp` at `now`.
    ///
    /// # Errors
    ///
    /// A stamp not above the node's last, or not above the one received.
    pub(super) fn receive(&mut self, node: usize, now: u64, stamp: u64) -> Result<u64, String> {
        let next = self.advance(node, now, stamp)?;
        if next <= stamp {
            return Err(format!("node {node} stamped {next} on receiving {stamp}, not after it"));
        }
        Ok(next)
    }

    /// The hybrid clock's rule. The wall part is the largest of the last
    /// stamp's, the reading's and `seen`'s, and the logical part counts on
    /// from the largest stamp of that wall part.
    fn advance(&mut self, node: usize, now: u64, seen: u64) -> Result<u64, String> {
        let last = self.stamps[node];
        let reading = u64::try_from(self.physical(node, now).max(0)).unwrap() << LOGICAL_BITS;
        let next = reading.max(last.max(seen) + 1);
        if next <= last {
            return Err(format!("node {node}'s stamps went from {last} to {next}"));
        }
        self.stamps[node] = next;
        Ok(next)
    }

    /// One moment. Each node up posts its reading to every other, and the
    /// readings arrived are judged. `up` and `cut` say which nodes are up
    /// and which links are cut.
    ///
    /// # Errors
    ///
    /// A node judged another past the offset that was not, or its stamps
    /// went wrong.
    pub(super) fn moment(&mut self, rng: &mut Rng, now: u64, (up, cut): (&[bool], &dyn Fn(usize, usize) -> bool)) -> Result<(), String> {
        let weather = Weather { drop: 0, duplicate: 0, delay: self.delay, late: 0, late_delay: self.delay };
        for from in (0..up.len()).filter(|n| up[*n]) {
            for to in (0..up.len()).filter(|n| *n != from) {
                let stamp = self.send(from, now)?;
                let reading = Reading { physical: self.physical(from, now), stamp, offset: self.offsets[from] };
                self.post.send(rng, (weather, now), (from, to), reading);
            }
        }
        for (from, to, reading) in self.post.arrivals(now, cut) {
            if up[to] {
                self.receive(to, now, reading.stamp)?;
                self.judge(to, from, now, reading)?;
            }
        }
        Ok(())
    }

    /// Node `me` judges `peer` from its reading. The reading took one to
    /// `delay` moments, so the difference of the clocks lies within a
    /// known span. If all of it is past the maximum offset, the peer is
    /// far. A node far from a majority of the others stops serving.
    fn judge(&mut self, me: usize, peer: usize, now: u64, reading: Reading) -> Result<(), String> {
        let lag = self.physical(me, now) - reading.physical;
        let (least, most) = (lag - i64::try_from(self.delay).unwrap() * MS_PER_MOMENT, lag - MS_PER_MOMENT);
        let far = least > self.max_offset || most < -self.max_offset;
        let truly = (self.offsets[me] - reading.offset).abs() > self.max_offset;
        if far && !truly {
            return Err(format!("node {me} judged node {peer} past the maximum offset, which it was not"));
        }
        if far {
            self.far[me].insert(peer);
        } else {
            self.far[me].remove(&peer);
        }
        let others = self.offsets.len().saturating_sub(1);
        let stop = self.far[me].len() * 2 > others;
        self.stops += u64::from(stop && !self.stopped[me]);
        self.stopped[me] = stop;
        Ok(())
    }

    /// Node `node` went down, and lost its judgements.
    pub(super) fn down(&mut self, node: usize) {
        self.far[node].clear();
        self.stopped[node] = false;
        self.post.lose_to(node);
    }

    /// The check at the end. No node is left stopped.
    ///
    /// # Errors
    ///
    /// The node stopped.
    pub(super) fn finish(&self) -> Result<(), String> {
        match self.stopped.iter().position(|s| *s) {
            Some(node) => Err(format!("node {node} still stops serving after the calm set the clocks right: {:?}", self.offsets)),
            None => Ok(()),
        }
    }
}

/// A number from `-bound` through `bound`.
fn spread(rng: &mut Rng, bound: i64) -> i64 {
    let width = u64::try_from(bound.max(0)).unwrap() * 2;
    i64::try_from(rng.between(0, width)).unwrap() - bound.max(0)
}
