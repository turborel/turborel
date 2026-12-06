//! \[EXTENSION\] What an approximate search asks of an engine, from the
//! query's `Approximation` (vector_standard §9.2, R9.3, R9.4,
//! R13.2). It asks the rows wanted, the candidate list of a graph
//! (DiskANN's L, HNSW's ef), DiskANN's beam width, IVF's probes, and a
//! radius.
//!
//! A query's own search list or probes, or VECTOR.SEARCH_LIST and
//! VECTOR.BEAM_WIDTH, which the planner puts there, come first. Else a
//! TARGET ACCURACY is mapped to them, \[DESIGN\] as the share of the
//! candidates a search may miss. The list is `first × 100 / (101 −
//! accuracy)`, about nine times the rows at 90% and fifty at 99%. The
//! probes are the least that IVF measured to meet that accuracy as it
//! trained (`engine/ivf/calibrate.rs`, RULES.md D1580), since a share of
//! the lists fixed ahead met a target on some data and missed it on
//! other, and every list for an index that measured none, its one list
//! untrained. Else the index's own option serves. A
//! widened search (R9.3) multiplies the list and the probes, and a
//! post-filter's selectivity divides the rows the engine is asked for.

use crate::engine::ivf::Reach;
use crate::index::{Approximation, FilterHint};

/// A percentage's whole.
const PERCENT: usize = 100;
/// One past it, so an accuracy of 100% maps to a hundred times the rows.
const PAST_PERCENT: usize = 101;
/// The most candidates a search asks for, as DISKANN.SEARCH_LIST's and
/// HNSW.EF_SEARCH's greatest.
pub(crate) const MOST_LIST: usize = 10_000;
/// The least share of rows a post-filter is taken to keep. Below it the
/// rows asked would pass `MOST_LIST`.
const LEAST_SHARE: f64 = 0.001;

/// An approximate search's request, resolved but for the index's own
/// defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Ask {
    /// The rows the query asks for.
    pub(crate) first: usize,
    /// The rows the engine is asked for, `first` over a post-filter's
    /// share.
    pub(crate) wanted: usize,
    search_list: Option<u32>,
    /// DiskANN's W, if the query sets it.
    pub(crate) beam_width: Option<u32>,
    probes: Option<u32>,
    accuracy: Option<u8>,
    /// The index's own TARGET_ACCURACY, of one whose own list is not set.
    index_accuracy: Option<u8>,
    widen: u32,
    /// Every row within it, instead of the nearest.
    pub(crate) radius: Option<f64>,
    /// The share of rows the condition keeps, a percentage, of a post-filter.
    pub(crate) selectivity: Option<u32>,
}

impl Ask {
    /// What `a` asks.
    pub(crate) fn of(a: &Approximation) -> Ask {
        let first = a.first.max(1);
        let share = match a.filter {
            FilterHint::PostFilter(share) => Some(share.clamp(LEAST_SHARE, 1.0_f64)),
            FilterHint::None | FilterHint::InFilter => None,
        };
        let wanted = share.map_or(first, |s| rows_over(first, s));
        let selectivity = share.map(percent_of);
        Ask {
            first,
            wanted,
            search_list: a.search_list,
            beam_width: a.beam_width,
            probes: a.probes,
            accuracy: a.accuracy,
            index_accuracy: None,
            widen: a.widen.max(1),
            radius: a.radius,
            selectivity,
        }
    }

    /// This request of an index whose TARGET_ACCURACY is `accuracy`, none
    /// if its own list or probes are set (`options.rs`). A search that
    /// sets neither its list nor its accuracy aims at it (R9.4, R10.2).
    pub(crate) fn of_index(self, accuracy: Option<u8>) -> Ask {
        Ask { index_accuracy: accuracy, ..self }
    }

    /// The accuracy aimed at, the query's, else the index's.
    fn aim(&self) -> Option<u8> {
        self.accuracy.or(self.index_accuracy)
    }

    /// The candidate list. It is the query's, else its accuracy's, else
    /// the index's accuracy's, else the index's `own`. It is widened, at
    /// least the rows wanted, and at most `MOST_LIST`.
    pub(crate) fn list(&self, own: usize) -> usize {
        let base = match (self.search_list, self.aim()) {
            (Some(list), None | Some(_)) => usize::try_from(list).unwrap_or(MOST_LIST),
            (None, Some(accuracy)) => self.wanted.saturating_mul(PERCENT).checked_div(missed(accuracy)).unwrap_or(MOST_LIST),
            (None, None) => own,
        };
        base.saturating_mul(self.widening()).max(self.wanted).min(MOST_LIST.max(self.wanted))
    }

    /// The lists scanned of `lists`. They are the query's, else the least
    /// that `measured` gives for its accuracy or the index's, or every
    /// list if it gives none, else the index's `own`. They are widened, at
    /// least 1, and at most `lists`.
    pub(crate) fn probes(&self, lists: usize, own: usize, measured: &dyn Fn(u8) -> Option<usize>) -> usize {
        let base = match (self.probes, self.aim()) {
            (Some(probes), None | Some(_)) => usize::try_from(probes).unwrap_or(lists),
            (None, Some(accuracy)) => measured(accuracy).unwrap_or(lists),
            (None, None) => own,
        };
        base.saturating_mul(self.widening()).clamp(1, lists.max(1))
    }

    /// \[DESIGN\] (RULES.md D3930) What a search within a radius reads of
    /// the IVF lists its covering radii leave open. It is the query's own
    /// probes, widened, else the share its own accuracy below 100 asks,
    /// else every one, so the search finds every row within the radius.
    /// The index's TARGET_ACCURACY and NPROBE are of the nearest rows.
    pub(crate) fn reach(&self) -> Reach {
        match (self.probes, self.accuracy) {
            (Some(probes), _) => Reach::Lists(usize::try_from(probes).unwrap_or(usize::MAX).saturating_mul(self.widening()).max(1)),
            (None, Some(accuracy)) if usize::from(accuracy) < PERCENT => Reach::Share(accuracy),
            (None, Some(_) | None) => Reach::All,
        }
    }

    fn widening(&self) -> usize {
        usize::try_from(self.widen).unwrap_or(usize::MAX)
    }
}

/// The share of candidates an accuracy lets a search miss, of `PAST_PERCENT`.
fn missed(accuracy: u8) -> usize {
    PAST_PERCENT.saturating_sub(usize::from(accuracy.min(100))).max(1)
}

/// `first` over `share`, rounded up, at most `MOST_LIST`.
fn rows_over(first: usize, share: f64) -> usize {
    let mut rows = first;
    // Doubled up to the share's inverse, because no float converts to an
    // integer without a cast (R-NUM-2).
    let mut kept = share;
    while kept < 1.0_f64 && rows < MOST_LIST {
        rows = rows.saturating_mul(2);
        kept *= 2.0_f64;
    }
    rows.min(MOST_LIST.max(first))
}

/// How far a share times a hundred may sit above a whole percentage and
/// round to it, a product's rounding error.
const ROUNDING: f64 = 1e-9;

/// `share`, a fraction, as a whole percentage, at least 1.
fn percent_of(share: f64) -> u32 {
    (1_u32..=100).find(|p| f64::from(*p) + ROUNDING >= share * 100.0_f64).unwrap_or(100)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(search_list: Option<u32>, accuracy: Option<u8>, widen: u32, filter: FilterHint) -> Ask {
        Ask::of(&Approximation { first: 10, search_list, beam_width: None, probes: None, accuracy, widen, radius: None, filter })
    }

    /// Verifies: [EXTENSION] vector_standard §9.2 R9.4 A query's search
    /// list comes first, then its TARGET ACCURACY, mapped to about nine
    /// times the rows at 90% and fifty at 99%, then the index's
    /// TARGET_ACCURACY, then the index's own list; a
    /// widened search (R9.3) multiplies it; it is never below the rows
    /// asked nor past the greatest list.
    #[test]
    fn a_search_list_comes_from_the_query_its_accuracy_or_the_index() {
        assert_eq!(asked(Some(40), Some(99), 1, FilterHint::None).list(100), 40);
        assert_eq!(asked(None, Some(90), 1, FilterHint::None).list(100), 90);
        assert_eq!(asked(None, Some(99), 1, FilterHint::None).list(100), 500);
        assert_eq!(asked(None, None, 1, FilterHint::None).list(64), 64);
        assert_eq!(asked(None, None, 4, FilterHint::None).list(64), 256);
        assert_eq!(asked(Some(2), None, 1, FilterHint::None).list(64), 10);
        assert_eq!(asked(Some(9_000), None, 4, FilterHint::None).list(64), MOST_LIST);
        assert_eq!(asked(None, None, 1, FilterHint::None).of_index(Some(99)).list(64), 500);
        assert_eq!(asked(None, Some(90), 1, FilterHint::None).of_index(Some(99)).list(64), 90);
        assert_eq!(asked(Some(40), None, 1, FilterHint::None).of_index(Some(99)).list(64), 40);
        assert_eq!(asked(None, None, 1, FilterHint::None).of_index(None).list(64), 64);
    }

    /// Verifies: [EXTENSION] vector_standard §9.2 R9.4, RULES.md D1580.
    /// IVF's probes come from the query, then the least the index measured
    /// for its accuracy, then for the index's accuracy, every list if it
    /// measured none, then the index's own probes; widened, at least one,
    /// at most every list.
    #[test]
    fn probes_come_from_the_query_its_accuracy_or_the_index() {
        let measured = |accuracy: u8| Some(usize::from(accuracy) + 1);
        let none = |_: u8| None;
        let mut a = asked(None, Some(90), 1, FilterHint::None);
        assert_eq!(a.probes(900, 7, &measured), 91);
        assert_eq!(a.probes(900, 7, &none), 900, "every list, none measured");
        a.probes = Some(3);
        assert_eq!(a.probes(900, 7, &measured), 3);
        assert_eq!(asked(None, None, 2, FilterHint::None).probes(900, 7, &measured), 14);
        assert_eq!(asked(None, None, 1, FilterHint::None).probes(4, 0, &measured), 1);
        assert_eq!(asked(None, Some(100), 8, FilterHint::None).probes(16, 7, &measured), 16);
        assert_eq!(asked(None, None, 1, FilterHint::None).of_index(Some(80)).probes(900, 7, &measured), 81);
        assert_eq!(asked(None, None, 1, FilterHint::None).of_index(None).probes(900, 7, &measured), 7);
    }

    /// Verifies: [DESIGN] RULES.md D3930. A search within a radius reads
    /// every IVF list its covering radii leave open, whatever the index's
    /// accuracy, unless the query asks its own probes, widened, or its own
    /// accuracy below 100, as a share of them.
    #[test]
    fn a_range_reads_every_open_list_unless_the_query_asks_less() {
        assert_eq!(asked(None, None, 1, FilterHint::None).reach(), Reach::All);
        assert_eq!(asked(None, None, 1, FilterHint::None).of_index(Some(90)).reach(), Reach::All, "the index's accuracy");
        assert_eq!(asked(None, Some(100), 1, FilterHint::None).reach(), Reach::All);
        assert_eq!(asked(None, Some(90), 1, FilterHint::None).reach(), Reach::Share(90));
        let mut a = asked(None, Some(90), 2, FilterHint::None);
        a.probes = Some(3);
        assert_eq!(a.reach(), Reach::Lists(6));
    }

    /// Verifies: [EXTENSION] vector_standard R13.2 A post-filter keeping a
    /// share of the rows asks the engine for the rows over that share,
    /// rounded up to a power of two, and tells it the share as a
    /// percentage; an in-filter asks for the rows alone.
    #[test]
    fn a_post_filter_asks_for_more_rows() {
        let post = asked(None, None, 1, FilterHint::PostFilter(0.1_f64));
        assert_eq!((post.first, post.wanted, post.selectivity), (10, 160, Some(10)));
        let inside = asked(None, None, 1, FilterHint::InFilter);
        assert_eq!((inside.wanted, inside.selectivity), (10, None));
        let tiny = asked(None, None, 1, FilterHint::PostFilter(0.0_f64));
        assert!(tiny.wanted <= MOST_LIST && tiny.selectivity == Some(1));
    }
}
