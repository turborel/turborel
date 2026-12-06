//! \[DESIGN\] (RULES.md D1573) An R-tree's entries in stripes, by the x
//! of each entry's centre. The centre is the halves of its lower and
//! upper x added, so it is a function of the entry's bounds alone, the
//! same in IEEE arithmetic on every platform. The stripe's entries are
//! the same whatever shape a tree holding them has, as no split, packing
//! or order of inserts moves a centre. A stripe from above `above` to
//! `upto`, included, holds the entries whose centres lie there. Every
//! entry under a branch lies within its bounds, and the centre rises with
//! either x, so a branch whose bounds' x, halved and doubled as a centre
//! is, all lie outside the stripe holds none of it and is not read.

use super::RTree;
use super::node::Node;
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::spatial::Bounds;

/// \[DESIGN\] (RULES.md D3937) The most nodes of one level read for cuts,
/// as a B-link tree's cuts read (`engine/tree/cuts.rs`). A level is read
/// only while the one above holds fewer centres than asked, and a level of
/// more nodes than this holds more centres. So it bounds the cuts only of
/// a read asked for more than `MOST_NODES / CENTRES_PER_PART` parts, 1024,
/// as many as the most workers a server runs, each a part of four
/// centres. Reading a level costs a page a node, at most a node's least
/// fanout's share of the read it cuts, and this many pages bound what is
/// read before the read starts.
const MOST_NODES: usize = 4096;
/// \[DESIGN\] The centres read for each part asked, of which the cuts are
/// every so many, so a part's entries are within about a quarter of its
/// share whatever the centres' spread.
const CENTRES_PER_PART: usize = 4;

/// \[DESIGN\] (RULES.md D1573) The entries whose centres' x lie above
/// `above`, if given, and up to `upto`, included, if given.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stripe {
    /// The x every centre of it lies above, none for no lower bound.
    pub above: Option<f64>,
    /// The x every centre of it lies at or below, none for no upper bound.
    pub upto: Option<f64>,
}

/// The x of the centre of the x range from `lower` to `upper`.
fn centre(lower: f64, upper: f64) -> f64 {
    lower / 2.0_f64 + upper / 2.0_f64
}

/// The x of the centre of `bounds`, which parts are cut by.
#[must_use]
pub fn centre_x(bounds: Bounds) -> f64 {
    centre(bounds.lower()[0], bounds.upper()[0])
}

impl Stripe {
    /// Whether the centre `x` lies in it.
    fn has(self, x: f64) -> bool {
        self.above.is_none_or(|a| x > a) && self.upto.is_none_or(|u| x <= u)
    }

    /// Whether the entry of `bounds` is of it.
    #[must_use]
    pub fn holds(self, bounds: Bounds) -> bool {
        self.has(centre_x(bounds))
    }

    /// Whether an entry under a branch of `bounds` may be of it. The
    /// least centre there is of its lower x alone, the greatest of its
    /// upper.
    #[must_use]
    pub fn meets(self, bounds: Bounds) -> bool {
        let (lower, upper) = (bounds.lower()[0], bounds.upper()[0]);
        let below = self.above.is_some_and(|a| centre(upper, upper) <= a);
        let past = self.upto.is_some_and(|u| centre(lower, lower) > u);
        !below && !past
    }
}

impl RTree {
    /// This tree, its scans reading only the entries of `stripe`.
    #[must_use]
    pub fn striped(&self, stripe: Stripe) -> RTree {
        RTree { stripe: Some(stripe), ..self.clone() }
    }

    /// The stripe its scans read, if any.
    pub(super) fn stripe(&self) -> Option<Stripe> {
        self.stripe
    }

    /// \[DESIGN\] (RULES.md D1573) Up to about `most` x, ascending, each
    /// once, that cut the entries meeting `window`, or every entry, into
    /// stripes of about as many entries each. They are of the centres of
    /// the highest level holding enough branches or entries within it,
    /// read down from the root. A node split or emptied meanwhile makes
    /// the stripes less even, never wrong.
    ///
    /// # Errors
    ///
    /// As reading a node fails.
    pub fn centre_cuts(&self, window: Option<Bounds>, most: usize) -> Result<Vec<f64>> {
        let _pin = self.pin();
        let wanted = most.saturating_mul(CENTRES_PER_PART);
        let mut nodes: Vec<PageId> = vec![self.root()?.id];
        loop {
            let (mut centres, mut children) = (Vec::new(), Vec::new());
            let mut leaves = false;
            for id in &nodes {
                let node: Node = self.read(*id)?;
                leaves |= node.level == 0;
                for entry in node.entries.iter().filter(|e| window.is_none_or(|w| w.intersects(e.bounds))) {
                    centres.push(centre_x(entry.bounds));
                    children.push(PageId(entry.id));
                }
            }
            if leaves || centres.len() >= wanted || children.len() > MOST_NODES {
                return Ok(spread(centres, most));
            }
            nodes = children;
        }
    }
}

/// Up to about `most` of the cuts between `centres`, evenly spread,
/// ascending and each once. A cut is a centre, the last of its stripe.
fn spread(mut centres: Vec<f64>, most: usize) -> Vec<f64> {
    for centre in &mut centres {
        *centre += 0.0_f64;
    }
    centres.sort_unstable_by(f64::total_cmp);
    centres.dedup_by(|a, b| a.total_cmp(b).is_eq());
    let step = centres.len().div_ceil(most.max(1)).max(1);
    let mut cuts: Vec<f64> = centres.into_iter().skip(step.saturating_sub(1)).step_by(step).collect();
    // The last centre would leave the stripe past it empty.
    cuts.pop();
    cuts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(lower: f64, upper: f64) -> Bounds {
        Bounds::new([lower, 0.0], [upper, 0.0]).unwrap()
    }

    /// Verifies: [DESIGN] RULES.md R-TEST-8, D1573. MC/DC of `holds`, a
    /// centre above the lower x and at or below the upper, each condition
    /// shown alone to decide it, and of `meets`, a branch neither wholly
    /// at or below the lower nor wholly past the upper, likewise.
    #[test]
    fn stripes_hold_and_meet_mcdc() {
        let stripe = Stripe { above: Some(1.0_f64), upto: Some(3.0_f64) };
        assert!(stripe.holds(at(1.0, 3.0)), "centre 2, both hold");
        assert!(!stripe.holds(at(0.0, 2.0)), "centre 1, at the lower, not above it");
        assert!(stripe.holds(at(2.0, 4.0)), "centre 3, at the upper, included");
        assert!(!stripe.holds(at(3.0, 4.0)), "centre 3.5, past the upper");
        assert!(Stripe { above: None, upto: None }.holds(at(-9.0, 9.0)), "no bound");
        assert!(stripe.meets(at(0.0, 5.0)), "neither");
        assert!(!stripe.meets(at(0.0, 1.0)), "every centre at or below 1");
        assert!(stripe.meets(at(0.0, 1.5)), "a centre may pass 1");
        assert!(!stripe.meets(at(3.5, 9.0)), "every centre past 3");
        assert!(stripe.meets(at(3.0, 9.0)), "a centre may be 3");
        assert!(Stripe { above: None, upto: None }.meets(at(0.0, 0.0)), "no bound");
    }

    /// Verifies: [DESIGN] RULES.md D1573. Cuts are centres, ascending and
    /// each once, fewer than the parts asked; a negative zero is a zero.
    #[test]
    fn cuts_spread_over_their_centres() {
        assert_eq!(spread(vec![3.0_f64, 1.0_f64, 2.0_f64, 2.0_f64, 4.0_f64], 2), vec![2.0_f64]);
        assert_eq!(spread(vec![5.0_f64; 9], 4), Vec::<f64>::new(), "one centre, one part");
        assert_eq!(spread(vec![-0.0_f64, 0.0_f64, 1.0_f64], 3), vec![0.0_f64], "one zero");
        assert_eq!(spread(Vec::new(), 4), Vec::<f64>::new());
        assert_eq!(spread((0_i32..100_i32).map(f64::from).collect(), 1), Vec::<f64>::new(), "most 1");
    }
}
