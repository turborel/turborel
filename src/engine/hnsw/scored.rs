//! \[DESIGN\] (RULES.md D2790) How a search measures codes. A codec may
//! prepare, once for a query, a measure of its codes by the index's metric
//! (`CodeScore`), so a search scores each stored code where it lies, with
//! no vector decoded and nothing allocated. Where the codec has none that
//! ranks as the metric does, a search decodes each code into its own
//! buffer and measures it by the metric, as an index of full vectors
//! measures them.
//!
//! The built-in SQ8 codec measures a code by the five metrics of nearness
//! in space. Each is the metric of the vector the code stands for, summed
//! in one pass over the code's bytes, so it ranks as decoding and measuring
//! does but for rounding, and a radius compares to it.

use super::measure::{Metric, Probe};
use crate::vector::kernels::squared_norm;
use crate::vector::metric::{COSINE, DOT, EUCLIDEAN, EUCLIDEAN_SQUARED, MANHATTAN};

/// One query's measure of codes, prepared once for a search.
pub trait CodeScore {
    /// The distance from the query to the vector `code` stands for, whose
    /// squared norm the index keeps as `norm`. It is finite, or infinite
    /// for a vector it cannot measure.
    fn distance(&self, code: &[u8], norm: f32) -> f32;
}

/// A query's measure of codes, and whether its distances are the metric's
/// own, near enough that a radius compares to them.
pub struct Scorer<'a> {
    /// The measure.
    pub score: Box<dyn CodeScore + 'a>,
    /// Whether its distances are in the metric's units. BQ's Hamming
    /// distance ranks codes but counts bits.
    pub units: bool,
}

/// How a walk measures what it reaches from its query. It is the metric
/// with the query and its squared norm, and the query's measure of codes,
/// if the index keeps codes and its codec has one that serves.
#[derive(Clone, Copy)]
pub struct Gauge<'a> {
    /// The metric.
    pub metric: &'a Metric,
    /// The query and its squared norm.
    pub probe: Probe<'a>,
    /// The measure of codes, none to decode each code and measure it.
    pub codes: Option<&'a dyn CodeScore>,
    /// Whether `codes` only ranks, in no metric's units.
    ranks_only: bool,
}

impl<'a> Gauge<'a> {
    /// The gauge that measures decoded vectors only.
    pub fn full(metric: &'a Metric, probe: Probe<'a>) -> Gauge<'a> {
        Gauge { metric, probe, codes: None, ranks_only: false }
    }

    /// The gauge of `scorer` if it serves, of codes ranked alone, or of
    /// codes compared to a radius where `bounded`.
    pub fn of(metric: &'a Metric, probe: Probe<'a>, (scorer, bounded): (Option<&'a Scorer<'_>>, bool)) -> Gauge<'a> {
        let serving = scorer.filter(|s| s.units || !bounded);
        Gauge { metric, probe, codes: serving.map(|s| &*s.score), ranks_only: serving.is_some_and(|s| !s.units) }
    }

    /// How many times its re-rank pool a search by this gauge gives the
    /// executor, `ORDER_WIDENING` where its codes only rank and 1
    /// elsewhere (D2790).
    pub fn widening(&self) -> usize {
        if self.ranks_only { ORDER_WIDENING } else { 1 }
    }

    /// Whether a search by this gauge not re-ranked by the executor
    /// measures its widened pool again on decoded vectors and keeps the
    /// rows asked, nearest by those, as decoding every code kept them
    /// (D2790). Only where its codes only rank.
    pub fn decodes_pool(&self, rerank: bool) -> bool {
        self.ranks_only && !rerank
    }

    /// The gauge of decoded vectors, of the same metric and query.
    #[must_use]
    pub fn decoded(&self) -> Gauge<'a> {
        Gauge::full(self.metric, self.probe)
    }
}

/// \[DESIGN\] (RULES.md D2790) How many times `RERANK_FACTOR` rows a
/// search ranking codes by a measure that only ranks, BQ's Hamming
/// distance, gives the executor to measure exactly. Hamming distance
/// ranks some near rows past the rows that decoding ranked first, so the
/// pool is widened until the search finds at least the rows decoding
/// found. Over HNSW and IVF searches of BQ codes of three sets of 2,000
/// clustered vectors of 64 dimensions, 4 times the rows asked found 52 to
/// 57 in a hundred of the true nearest by Hamming distance and 56 to 62
/// decoding; 8 times found 86 to 91 and 12 times 99 to 100. So 2 is the
/// least widening that keeps the recall decoding had.
pub const ORDER_WIDENING: usize = 2;

/// The elements a sum keeps apart, so the compiler sums them in vector
/// registers, as eight lanes of `f32` fill a 256-bit register.
const LANES: usize = 8;

/// The sum over a code of `term(t, s, c)`, `t` and `s` the dimension's
/// entries of `terms` and `steps` and `c` its code byte.
#[inline]
fn summed(code: &[u8], (terms, steps): (&[f32], &[f32]), term: impl Fn(f32, f32, f32) -> f32) -> f32 {
    let (codes, code_rest) = code.as_chunks::<LANES>();
    let (ts, terms_rest) = terms.as_chunks::<LANES>();
    let (ss, steps_rest) = steps.as_chunks::<LANES>();
    let mut lanes = [0.0_f32; LANES];
    for ((code8, terms8), steps8) in codes.iter().zip(ts).zip(ss) {
        for (((lane, c), t), s) in lanes.iter_mut().zip(code8).zip(terms8).zip(steps8) {
            *lane += term(*t, *s, f32::from(*c));
        }
    }
    let rest = code_rest.iter().zip(terms_rest).zip(steps_rest).fold(0.0_f32, |sum, ((c, t), s)| sum + term(*t, *s, f32::from(*c)));
    lanes.iter().sum::<f32>() + rest
}

/// What an SQ8 measure sums, by metric.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sq8Kind {
    /// EUCLIDEAN_SQUARED.
    Square,
    /// EUCLIDEAN.
    Euclidean,
    /// MANHATTAN.
    Gap,
    /// DOT.
    Dot,
    /// COSINE.
    Cosine,
}

/// A query's measure of SQ8 codes. A code's dimension stands for
/// `low + step × c`. The measures of a difference keep `q − low` as their
/// terms, and sum `(t − step × c)²` or its absolute value. The measures of
/// a product keep `q × step` and `q · low`, so `q · v` is that sum plus
/// the terms' products with the code.
struct Sq8Score<'a> {
    kind: Sq8Kind,
    terms: Vec<f32>,
    steps: &'a [f32],
    /// `q · low`, of a product.
    base: f32,
    /// The query's squared norm, of COSINE.
    query_norm: f32,
}

impl CodeScore for Sq8Score<'_> {
    fn distance(&self, code: &[u8], norm: f32) -> f32 {
        let both = (self.terms.as_slice(), self.steps);
        let d = match self.kind {
            Sq8Kind::Square => summed(code, both, |t, s, c| (t - s * c) * (t - s * c)),
            Sq8Kind::Euclidean => summed(code, both, |t, s, c| (t - s * c) * (t - s * c)).sqrt(),
            Sq8Kind::Gap => summed(code, both, |t, s, c| (t - s * c).abs()),
            Sq8Kind::Dot => -(self.base + summed(code, (both.0, both.0), |t, _, c| t * c)),
            Sq8Kind::Cosine => {
                let dot = self.base + summed(code, (both.0, both.0), |t, _, c| t * c);
                // As `adapt::cosine_normed` measures, of the norms kept.
                let scale = (self.query_norm * norm).sqrt();
                if scale > 0.0_f32 { 1.0_f32 - dot / scale } else { 1.0_f32 }
            }
        };
        if d.is_finite() { d } else { f32::INFINITY }
    }
}

/// The SQ8 measure of codes from `q` by `metric`, of a codec of each
/// dimension's least value `low` and step `steps`, if the metric is one
/// of nearness in space. Its distances are the metric's own.
pub fn sq8<'a>(q: &[f32], metric: &Metric, (low, steps): (&[f32], &'a [f32])) -> Option<Scorer<'a>> {
    let kind = [
        (EUCLIDEAN_SQUARED, Sq8Kind::Square),
        (EUCLIDEAN, Sq8Kind::Euclidean),
        (MANHATTAN, Sq8Kind::Gap),
        (DOT, Sq8Kind::Dot),
        (COSINE, Sq8Kind::Cosine),
    ]
    .into_iter()
    .find_map(|(name, kind)| (name == metric.name()).then_some(kind))?;
    let product = matches!(kind, Sq8Kind::Dot | Sq8Kind::Cosine);
    let terms: Vec<f32> =
        if product { q.iter().zip(steps).map(|(x, s)| x * s).collect() } else { q.iter().zip(low).map(|(x, l)| x - l).collect() };
    let base = if product { q.iter().zip(low).map(|(x, l)| x * l).sum() } else { 0.0_f32 };
    let score = Sq8Score { kind, terms, steps, base, query_norm: squared_norm(q) };
    Some(Scorer { score: Box::new(score), units: true })
}
