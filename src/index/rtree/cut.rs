//! \[DESIGN\] (RULES.md D1573) An R-tree index's entries cut into parts
//! read apart (RULES.md D297), in stripes by the x of each entry's
//! envelope centre (`engine/rtree/stripe.rs`). A centre is of the entry's
//! bounds alone, which a member logs as its key, so the order is the same
//! on every member of a replica group whatever its tree's shape. Two
//! members' trees split and pack apart, so no subtree, page or node
//! order is trusted; a member cuts its own copy where the asking node
//! cut, and each stripe is the same entries there (RULES.md D1508). Each
//! part reads only the subtrees whose bounds may hold a centre of its
//! stripe, and the window its probe reads.
//!
//! Every entry has an envelope, of finite coordinates. A geometry with
//! none, an empty one, is projected to the origin (`geometry.rs`), so its
//! centre is 0. A cut is an x as eight bytes whose order is its number's,
//! the sign bit flipped of a positive and every bit of a negative, and a
//! negative zero is a zero. Bytes of NaN, or of other lengths, are no
//! cut.

use std::sync::Arc;

use super::{RTreeIndex, probe};
use crate::engine::rtree::Stripe;
use crate::index::{Entries, Index, Probe};
use crate::spatial::Bounds;

/// The sign bit of an f64.
const SIGN: u64 = 1 << 63_u32;

/// The bytes of the cut at `x`, ordered as their numbers are.
fn cut_of(x: f64) -> Vec<u8> {
    let bits = (x + 0.0_f64).to_bits();
    let ordered = if bits & SIGN == 0 { bits | SIGN } else { !bits };
    ordered.to_be_bytes().to_vec()
}

/// The x a cut's bytes name, none if they are not a cut's.
fn x_of(cut: &[u8]) -> Option<f64> {
    let ordered = u64::from_be_bytes(cut.try_into().ok()?);
    let x = f64::from_bits(if ordered & SIGN == 0 { !ordered } else { ordered & !SIGN });
    (!x.is_nan()).then_some(x)
}

/// The stripes `cuts` make, each from above the cut before it to its own,
/// included. None if a cut is not one or they do not ascend.
fn stripes_of(cuts: &[Vec<u8>]) -> Option<Vec<Stripe>> {
    let xs = cuts.iter().map(|c| x_of(c)).collect::<Option<Vec<f64>>>()?;
    if xs.windows(2).any(|pair| pair.first() >= pair.last()) {
        return None;
    }
    let lows = std::iter::once(None).chain(xs.iter().copied().map(Some));
    let highs = xs.iter().copied().map(Some).chain(std::iter::once(None));
    Some(lows.zip(highs).map(|(above, upto)| Stripe { above, upto }).collect())
}

/// What a probe reads of the tree.
enum Read {
    /// No entry.
    Nothing,
    /// The entries meeting a window, or every entry if none.
    Within(Option<Bounds>),
}

/// \[DESIGN\] (RULES.md D1570, D1573) Whether an R-tree, of a geometry key
/// if `geometry`, cuts a probe of `probe`'s kind. Its search answers a
/// function's call only of a geometry index (`Index::search_for`), and
/// every other kind of either. It is of the kind and the key alone, as
/// EXPLAIN shows the cut before the read (`index::scan_cut_order`).
pub(in crate::index) fn cut_probe(geometry: bool, probe: &Probe) -> bool {
    geometry || !matches!(probe, Probe::Predicate { .. })
}

impl RTreeIndex {
    /// Whether the index answers `probe` (`cut_probe`).
    fn cuttable(&self, probe: &Probe) -> bool {
        cut_probe(self.srid.is_some(), probe)
    }

    /// What `probe` reads of the tree.
    fn window(&self, probe: &Probe) -> Read {
        if self.srid.is_none() {
            return probe::window(probe, self.width).map_or(Read::Nothing, |w| Read::Within(Some(w)));
        }
        match self.read_region(probe).as_deref() {
            None => Read::Within(None),
            Some([]) => Read::Nothing,
            Some(windows) => Read::Within(windows.iter().copied().reduce(Bounds::union)),
        }
    }

    /// \[DESIGN\] (RULES.md D1573) The cuts of `probe`'s entries into up
    /// to about `most` stripes (`Index::cuts`). A probe reading nothing is
    /// one part. A failed read of the tree cuts nothing, and the search
    /// reads whole.
    pub(super) fn cut(&self, probe: &Probe, most: usize) -> Option<Vec<Vec<u8>>> {
        if !self.cuttable(probe) {
            return None;
        }
        let Read::Within(window) = self.window(probe) else { return Some(Vec::new()) };
        let xs = self.tree.centre_cuts(window, most).ok()?;
        Some(xs.into_iter().map(cut_of).collect())
    }

    /// \[DESIGN\] (RULES.md D1573) `probe`'s entries in the stripes `cuts`
    /// make, each read apart as the search reads them, of a tree reading
    /// only its stripe (`Index::ranges_at`).
    pub(super) fn cut_at(self: Arc<Self>, probe: &Probe, cuts: &[Vec<u8>]) -> Option<Vec<Entries>> {
        if !self.cuttable(probe) {
            return None;
        }
        let stripes = stripes_of(cuts)?;
        let parts = stripes.into_iter().map(|stripe| -> Entries {
            let found = self.matching_in(&self.tree.striped(stripe), probe, true);
            let owner = Arc::clone(&self);
            Box::new(found.inspect(move |_| {
                let _held = &owner;
            }))
        });
        Some(parts.collect())
    }
}

/// The x of a cut, for the tests that read where one lies.
#[cfg(test)]
pub(super) fn x(cut: &[u8]) -> Option<f64> {
    x_of(cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1573. A cut's bytes are ordered as
    /// their numbers are, each read back, a negative zero a zero, and NaN
    /// or bytes of another length no cut.
    #[test]
    fn cut_bytes_keep_the_order_of_their_numbers() {
        let xs = [f64::MIN, -1.5_f64, -f64::MIN_POSITIVE, -0.0_f64, 0.0_f64, 5e-324_f64, 1.0_f64, f64::MAX];
        for pair in xs.windows(2) {
            assert!(cut_of(pair[0]) <= cut_of(pair[1]), "{pair:?}");
        }
        assert_eq!(cut_of(-0.0), cut_of(0.0));
        for x in xs {
            assert_eq!(x_of(&cut_of(x)).map(f64::to_bits), Some((x + 0.0).to_bits()));
        }
        assert_eq!(x_of(&cut_of(f64::NAN)), None);
        assert_eq!(x_of(&[0; 7]), None);
    }

    /// Verifies: [DESIGN] RULES.md D1573. Cuts make one stripe more than
    /// they are; cuts equal or descending, or one of NaN, make none.
    #[test]
    fn cuts_bound_their_stripes() {
        let stripes = stripes_of(&[cut_of(1.0), cut_of(2.0)]).unwrap();
        assert_eq!(
            stripes,
            vec![
                Stripe { above: None, upto: Some(1.0_f64) },
                Stripe { above: Some(1.0_f64), upto: Some(2.0_f64) },
                Stripe { above: Some(2.0_f64), upto: None },
            ]
        );
        assert_eq!(stripes_of(&[]), Some(vec![Stripe { above: None, upto: None }]));
        assert_eq!(stripes_of(&[cut_of(2.0), cut_of(1.0)]), None);
        assert_eq!(stripes_of(&[cut_of(-0.0), cut_of(0.0)]), None, "one zero twice");
        assert_eq!(stripes_of(&[cut_of(f64::NAN)]), None);
    }
}
