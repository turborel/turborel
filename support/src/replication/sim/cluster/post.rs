//! Messages between the nodes of a run of many groups, beside the groups'
//! own frames (RULES.md D1880). The clocks' stamps and the pages'
//! transfers go by post. The post loses, duplicates, delays and so
//! reorders them as its weather says, and loses those a cut link stops.

use super::super::{Rng, Weather};

/// A message on its way.
#[derive(Debug, Clone)]
struct Flight<M> {
    due: u64,
    from: usize,
    to: usize,
    message: M,
}

/// Messages of one kind on their way between nodes.
#[derive(Debug)]
pub(super) struct Post<M> {
    flights: Vec<Flight<M>>,
    /// Messages sent, copies counted once.
    pub(super) sent: u64,
}

impl<M> Default for Post<M> {
    fn default() -> Post<M> {
        Post { flights: Vec::new(), sent: 0 }
    }
}

impl<M: Clone> Post<M> {
    /// Sends `message` from node `from` to node `to` at `now`, by
    /// `weather`.
    pub(super) fn send(&mut self, rng: &mut Rng, (weather, now): (Weather, u64), (from, to): (usize, usize), message: M) {
        self.sent += 1;
        if rng.chance(weather.drop) {
            return;
        }
        let copies: u32 = if rng.chance(weather.duplicate) { 2 } else { 1 };
        for _ in 0..copies {
            let most = if rng.chance(weather.late) { weather.late_delay } else { weather.delay };
            let due = now + rng.between(1, most.max(1));
            self.flights.push(Flight { due, from, to, message: message.clone() });
        }
    }

    /// The messages due by `now`, taken in the order sent, as sender,
    /// receiver and message. Those `stopped` stops are lost.
    pub(super) fn arrivals(&mut self, now: u64, stopped: impl Fn(usize, usize) -> bool) -> Vec<(usize, usize, M)> {
        let (due, waiting): (Vec<Flight<M>>, Vec<Flight<M>>) = self.flights.drain(..).partition(|f| f.due <= now);
        self.flights = waiting;
        due.into_iter().filter(|f| !stopped(f.from, f.to)).map(|f| (f.from, f.to, f.message)).collect()
    }

    /// Drops every message to node `to`, as it went down.
    pub(super) fn lose_to(&mut self, to: usize) {
        self.flights.retain(|f| f.to != to);
    }
}
