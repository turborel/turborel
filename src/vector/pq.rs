//! \[EXTENSION\] PQ, product quantization (vector_standard §7.2; Jégou,
//! Douze and Schmid, "Product quantization for nearest neighbor search",
//! IEEE TPAMI 2011). The dimensions are split into `m` consecutive
//! subspaces. Each is coded by the nearest of up to 256 centroids that
//! k-means finds there, so a code is `m` bytes (nbits 8). A query's
//! distances to every centroid are tabulated once, and a code's distance
//! is then `m` lookups.

use std::sync::Arc;

use super::quantizer::{
    CODEBOOK_VERSION, CodeDistance, Codebook, Decoding, Measure, PQ, Quantizer, Ranking, bad_codebook, collect, finish, floats, measure,
    training, word_at,
};
use super::random::Random;
use crate::engine::spread::{Alone, Spread, per_point};
use crate::error::Result;
use crate::kernels::DistanceTerm;
use crate::kernels::portable::distance::{LANES, distance_f32};
use crate::vector::metric::VectorMetric;

/// The most centroids a subspace has, one for each value of a byte.
const CENTROIDS: usize = 256;
/// k-means rounds at most, as past a dozen or so assignments rarely move.
const ROUNDS: usize = 16;
/// Dimensions a code byte stands for by default, as PQ_BYTES = dim / 4
/// (vector_standard §10.4).
const DIMS_PER_BYTE: u32 = 4;
/// The bytes of a codebook's header. They hold the version, the dimension
/// count, the subspace count and the centroids in each.
const HEADER: usize = 13;

/// The PQ quantizer.
#[derive(Debug, Clone, Copy)]
pub struct ProductQuantizer;

/// A trained PQ codebook.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ProductCodebook {
    dims: u32,
    /// Centroids in each subspace.
    k: usize,
    /// Each subspace's first dimension and width.
    spans: Vec<(usize, usize)>,
    /// Each subspace's centroids, `k` of its width, one after another.
    centroids: Vec<Vec<f32>>,
    /// Each centroid's squared norm, subspace by subspace, `k` each. A
    /// COSINE table sums these for a code. They are made once with the
    /// codebook, not for each query, and are derived, so never written.
    norms: Vec<f32>,
    /// Each subspace's centroids by dimension, the `k` centroids' first
    /// elements, then their second, and so on, so a query's table sums
    /// each dimension across every centroid at once. Derived, so never
    /// written.
    columns: Vec<Vec<f32>>,
}

/// Each subspace's centroids by dimension (`ProductCodebook::columns`).
fn columns_of(spans: &[(usize, usize)], centroids: &[Vec<f32>], k: usize) -> Vec<Vec<f32>> {
    spans
        .iter()
        .zip(centroids)
        .map(|(span, cents)| {
            (0..span.1).flat_map(|j| (0..k).map(move |c| centroid(cents, span.1, c).get(j).copied().unwrap_or_default())).collect()
        })
        .collect()
}

/// The squared norm of every centroid, subspace by subspace, summed as a
/// query's table sums its terms, so a table's distances are the same as
/// when each was summed for the query.
fn norms_of(spans: &[(usize, usize)], centroids: &[Vec<f32>], k: usize) -> Vec<f32> {
    let mut norms = Vec::with_capacity(spans.len().saturating_mul(k));
    for (span, cents) in spans.iter().zip(centroids) {
        norms.extend((0..k).map(|c| {
            let cent = centroid(cents, span.1, c);
            distance_f32(cent, cent, DistanceTerm::Dot)
        }));
    }
    norms
}

impl ProductCodebook {
    fn new(dims: u32, k: usize, spans: Vec<(usize, usize)>, centroids: Vec<Vec<f32>>) -> ProductCodebook {
        let norms = norms_of(&spans, &centroids, k);
        let columns = columns_of(&spans, &centroids, k);
        ProductCodebook { dims, k, spans, centroids, norms, columns }
    }
}

/// \[EXTENSION\] A codebook of `k` centroids in each of the subspaces
/// `widths` wide, one after another. Each entry of `centroids` holds a
/// subspace's `k` centroids of its width. It is a plug-in quantizer's
/// training (RULES.md D221). The database then encodes, decodes and
/// measures by it as by PQ's own.
///
/// # Errors
///
/// SQLCODE -301 if `k` is not 1 to 256, the widths do not add to `dims`,
/// or a subspace's centroids are not `k` of its width.
pub(crate) fn product_codebook(dims: u32, k: usize, widths: &[usize], centroids: Vec<Vec<f32>>) -> Result<Box<dyn Codebook>> {
    let total = widths.iter().try_fold(0_usize, |sum, w| sum.checked_add(*w));
    let fits = centroids.len() == widths.len() && centroids.iter().zip(widths).all(|(c, w)| Some(c.len()) == w.checked_mul(k));
    let spanned = total == usize::try_from(dims).ok() && !widths.is_empty() && widths.iter().all(|w| *w > 0);
    if !(1..=CENTROIDS).contains(&k) || !spanned || !fits {
        return Err(training("a plug-in's codebook is not centroids of 1 to 256 in subspaces spanning the dimensions"));
    }
    let mut start = 0_usize;
    let spans = widths
        .iter()
        .map(|w| {
            let span = (start, *w);
            start = start.saturating_add(*w);
            span
        })
        .collect();
    Ok(Box::new(ProductCodebook::new(dims, k, spans, centroids)))
}

/// `dims` split into `m` consecutive spans, the first ones a dimension
/// wider where `m` does not divide `dims`.
fn spans(dims: usize, m: usize) -> Vec<(usize, usize)> {
    let base = dims.checked_div(m).unwrap_or_default();
    let wider = dims.checked_rem(m).unwrap_or_default();
    let mut start = 0_usize;
    (0..m)
        .map(|s| {
            let width = base.saturating_add(usize::from(s < wider));
            let span = (start, width);
            start = start.saturating_add(width);
            span
        })
        .collect()
}

fn part(v: &[f32], (start, width): (usize, usize)) -> &[f32] {
    v.get(start..start.saturating_add(width)).unwrap_or_default()
}

/// \[DESIGN\] (RULES.md D571, D2790) Appends to `out` the term of `q`
/// with each of the `k` centroids of a span shorter than the kernels'
/// lanes, whose centroids `column` holds by dimension. Every kernel sums
/// so short a span pair by pair from 0, after lanes that hold 0, so this
/// gives its sums bit for bit. A query's table of a long vector's codes
/// is many such spans, and summing each centroid's span alone waited on
/// each addition in turn, which cost a search more than its scan of a few
/// thousand codes. So each dimension is summed across every centroid at
/// once, each centroid's sum still in its own order.
fn short_terms(q: &[f32], (column, k): (&[f32], usize), term: DistanceTerm, out: &mut Vec<f32>) {
    match term {
        DistanceTerm::Square => across(q, (column, k), out, |p, x| (p - x) * (p - x)),
        DistanceTerm::Dot => across(q, (column, k), out, |p, x| p * x),
        DistanceTerm::Gap => across(q, (column, k), out, |p, x| (p - x).abs()),
    }
}

/// `short_terms` of the term `f`.
#[inline]
fn across(q: &[f32], (column, k): (&[f32], usize), out: &mut Vec<f32>, f: impl Fn(f32, f32) -> f32) {
    let start = out.len();
    out.resize(start.saturating_add(k), 0.0);
    let sums = out.get_mut(start..).unwrap_or_default();
    for (p, xs) in q.iter().zip(column.chunks_exact(k.max(1))) {
        for (sum, x) in sums.iter_mut().zip(xs) {
            *sum += f(*p, *x);
        }
    }
    // As a kernel adds its lanes of 0 first, so a sum of -0 is 0 here too.
    for sum in sums {
        *sum += 0.0_f32;
    }
}

fn centroid(all: &[f32], width: usize, c: usize) -> &[f32] {
    let start = c.saturating_mul(width);
    all.get(start..start.saturating_add(width)).unwrap_or_default()
}

/// The nearest of `centroids`, `width` wide, to `point`.
fn nearest(centroids: &[f32], width: usize, point: &[f32]) -> usize {
    let mut best = (0_usize, f32::INFINITY);
    for (c, cent) in centroids.chunks_exact(width.max(1)).enumerate() {
        let d = distance_f32(point, cent, DistanceTerm::Square);
        if d < best.1 {
            best = (c, d);
        }
    }
    best.0
}

/// k-means over `points`, `width` wide one after another. It starts from
/// `k` of them, picked in a seeded shuffle, and then runs rounds of
/// assignment and means until no point moves. A centroid left with no
/// point keeps its place. Each round's assignments are measured in pieces
/// `spread` runs and gathered in point order (RULES.md D1569), so the
/// centroids are the same at any degree.
///
/// # Errors
///
/// As `Spread::each`.
fn k_means(points: &Arc<Vec<f32>>, width: usize, k: usize, (random, spread): (&mut Random, &dyn Spread)) -> Result<Vec<f32>> {
    let n = points.len().checked_div(width.max(1)).unwrap_or_default();
    let mut order: Vec<usize> = (0..n).collect();
    random.shuffle(&mut order);
    let mut centroids: Vec<f32> = order.iter().take(k).flat_map(|&i| centroid(points, width, i).iter().copied()).collect();
    let mut owner = vec![usize::MAX; n];
    for _ in 0..ROUNDS {
        let now = Arc::new(centroids.clone());
        let assigned = per_point(spread, (points, width), k, move |point| nearest(&now, width, point))?;
        if assigned == owner {
            break;
        }
        owner = assigned;
        means(&mut centroids, width, points, &owner);
    }
    Ok(centroids)
}

fn means(centroids: &mut [f32], width: usize, points: &[f32], owner: &[usize]) {
    let mut sums = vec![0.0_f64; centroids.len()];
    let mut counts = vec![0_u32; centroids.len().checked_div(width.max(1)).unwrap_or_default()];
    for (point, &c) in points.chunks_exact(width.max(1)).zip(owner) {
        if let Some(count) = counts.get_mut(c) {
            *count = count.saturating_add(1);
        }
        let start = c.saturating_mul(width);
        for (sum, x) in sums.iter_mut().skip(start).take(width).zip(point.iter()) {
            *sum += f64::from(*x);
        }
    }
    for ((cent, sum), count) in centroids.chunks_exact_mut(width.max(1)).zip(sums.chunks_exact(width.max(1))).zip(counts) {
        if count == 0 {
            continue;
        }
        for (x, s) in cent.iter_mut().zip(sum) {
            *x = super::single(s / f64::from(count));
        }
    }
}

/// A codebook trained on `sample` as `Quantizer::train` tells, its
/// k-means measured by `spread`.
fn trained(
    sample: &mut dyn Iterator<Item = Result<Vec<f32>>>,
    dims: u32,
    (code_bytes, seed): (usize, u64),
    spread: &dyn Spread,
) -> Result<Box<dyn Codebook>> {
    let vectors = collect(sample, dims)?;
    let width = usize::try_from(dims).unwrap_or_default();
    let m =
        if code_bytes == 0 { usize::try_from(dims.checked_div(DIMS_PER_BYTE).unwrap_or_default().max(1)).unwrap_or(1) } else { code_bytes };
    if m > width {
        return Err(training(&format!("PQ codes of {m} bytes need at least {m} dimensions")));
    }
    let k = vectors.len().min(CENTROIDS);
    let spans = spans(width, m);
    let mut random = Random::new(seed);
    let mut centroids = Vec::with_capacity(spans.len());
    for span in &spans {
        let points: Arc<Vec<f32>> = Arc::new(vectors.iter().flat_map(|v| part(v, *span).iter().copied()).collect());
        centroids.push(k_means(&points, span.1, k, (&mut random, spread))?);
    }
    Ok(Box::new(ProductCodebook::new(dims, k, spans, centroids)))
}

impl Quantizer for ProductQuantizer {
    fn name(&self) -> &'static str {
        PQ
    }

    fn train(
        &self,
        sample: &mut dyn Iterator<Item = Result<Vec<f32>>>,
        dims: u32,
        code_bytes: usize,
        seed: u64,
    ) -> Result<Box<dyn Codebook>> {
        trained(sample, dims, (code_bytes, seed), &Alone)
    }

    fn train_spread(
        &self,
        sample: &mut dyn Iterator<Item = Result<Vec<f32>>>,
        dims: u32,
        (code_bytes, seed): (usize, u64),
        spread: &dyn Spread,
    ) -> Result<Box<dyn Codebook>> {
        trained(sample, dims, (code_bytes, seed), spread)
    }

    fn read(&self, bytes: &[u8]) -> Result<Box<dyn Codebook>> {
        let bad = || bad_codebook(PQ);
        let (version, dims, m, k) = (bytes.first(), word_at(bytes, 1), word_at(bytes, 5), word_at(bytes, 9));
        let (Some(&CODEBOOK_VERSION), Some(dims), Some(m), Some(k)) = (version, dims, m, k) else { return Err(bad()) };
        let (width, m, k) =
            (usize::try_from(dims).map_err(|_| bad())?, usize::try_from(m).map_err(|_| bad())?, usize::try_from(k).map_err(|_| bad())?);
        let floats_len = width.checked_mul(k).and_then(|n| n.checked_mul(4)).ok_or_else(bad)?;
        if m == 0 || m > width || k == 0 || k > CENTROIDS || bytes.len() != HEADER.saturating_add(floats_len) {
            return Err(bad());
        }
        let all = floats(bytes.get(HEADER..).unwrap_or_default());
        let spans = spans(width, m);
        let mut at = 0_usize;
        let centroids = spans
            .iter()
            .map(|(_, w)| {
                let n = w.saturating_mul(k);
                let taken = all.get(at..at.saturating_add(n)).unwrap_or_default().to_vec();
                at = at.saturating_add(n);
                taken
            })
            .collect();
        Ok(Box::new(ProductCodebook::new(dims, k, spans, centroids)))
    }
}

/// A query's table. It holds the query's term with each centroid of each
/// subspace, and the codebook's squared norms of the centroids for
/// COSINE.
struct Table<'a> {
    measure: Measure,
    k: usize,
    terms: Vec<f32>,
    norms: &'a [f32],
    query_norm: f64,
}

impl Table<'_> {
    /// The sum of `of`'s entries that `code` picks, one of each subspace.
    #[inline]
    fn picked(&self, code: &[u8], of: &[f32]) -> f64 {
        code.iter().enumerate().fold(0.0_f64, |sum, (s, c)| {
            let at = s.saturating_mul(self.k).saturating_add(usize::from(*c));
            sum + f64::from(of.get(at).copied().unwrap_or_default())
        })
    }
}

impl CodeDistance for Table<'_> {
    fn distance(&self, code: &[u8]) -> f32 {
        let sum = self.picked(code, &self.terms);
        // Only COSINE reads the reconstruction's squared norm, so the
        // other measures skip its lookups.
        let squares = if self.measure == Measure::Cosine { self.picked(code, self.norms) } else { 0.0_f64 };
        finish(self.measure, sum, squares, self.query_norm)
    }
}

impl Codebook for ProductCodebook {
    fn code_bytes(&self) -> usize {
        self.spans.len()
    }

    fn dims(&self) -> u32 {
        self.dims
    }

    fn encode(&self, v: &[f32], out: &mut [u8]) {
        for ((slot, span), cents) in out.iter_mut().zip(&self.spans).zip(&self.centroids) {
            *slot = u8::try_from(nearest(cents, span.1, part(v, *span))).unwrap_or_default();
        }
    }

    fn decode(&self, code: &[u8], out: &mut Vec<f32>) {
        out.clear();
        for ((c, span), cents) in code.iter().zip(&self.spans).zip(&self.centroids) {
            out.extend_from_slice(centroid(cents, span.1, usize::from(*c)));
        }
    }

    fn decode_into(&self, code: &[u8], out: &mut [f32]) {
        let mut rest = out;
        for ((c, span), cents) in code.iter().zip(&self.spans).zip(&self.centroids) {
            let Some((part, after)) = rest.split_at_mut_checked(span.1) else { return };
            part.iter_mut().zip(centroid(cents, span.1, usize::from(*c))).for_each(|(o, x)| *o = *x);
            rest = after;
        }
    }

    fn ranks(&self, metric: &dyn VectorMetric) -> Ranking {
        if measure(metric).is_some() { Ranking::Metric } else { Ranking::Decoded }
    }

    fn table<'a>(&'a self, query: &[f32], metric: &'a dyn VectorMetric) -> Box<dyn CodeDistance + 'a> {
        let Some(m) = measure(metric) else { return Box::new(Decoding::new(self, query, metric)) };
        let term = match m {
            Measure::Square | Measure::Euclidean => DistanceTerm::Square,
            Measure::Dot | Measure::Cosine => DistanceTerm::Dot,
            Measure::Gap => DistanceTerm::Gap,
        };
        // The query's terms with every centroid, on the kernels the metric
        // sums on, the database's (RULES.md D571).
        let kernels = metric.kernels();
        let mut terms = Vec::with_capacity(self.norms.len());
        for ((span, cents), column) in self.spans.iter().zip(&self.centroids).zip(&self.columns) {
            let q = part(query, *span);
            if span.1 < LANES {
                short_terms(q, (column, self.k), term, &mut terms);
            } else {
                terms.extend((0..self.k).map(|c| kernels.distance_f32(q, centroid(cents, span.1, c), term)));
            }
        }
        Box::new(Table { measure: m, k: self.k, terms, norms: &self.norms, query_norm: super::quantizer::norm_of(query) })
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.push(CODEBOOK_VERSION);
        for n in [self.dims, u32::try_from(self.spans.len()).unwrap_or_default(), u32::try_from(self.k).unwrap_or_default()] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        for cents in &self.centroids {
            out.extend(cents.iter().flat_map(|x| x.to_le_bytes()));
        }
    }
}
