//! \[EXTENSION\] The database's metrics and quantizers (`vector/metric.rs`,
//! `vector/quantizer.rs`, the extension points of vector_standard
//! §6.2, §7.2, §8) adapted to the small traits the engines
//! compute with, which know no registry. They are a distance over two
//! `f32` slices, DiskANN's `Quantizer`, `Codes` and `CodeTable`, and
//! HNSW's and IVF's `Quantizer` and `Codec`.
//!
//! A built-in metric is measured on the slices at once, by the kernels it
//! sums on, the database's (RULES.md D571). An index orders candidates
//! only, and the executor measures each again by the SQL call (D94), so
//! the `f32` sum of a FLOAT16 or INT8 column (R3.10) serves. A
//! user-defined metric is given the two vectors in the column's own
//! format, as a SQL call gives them. A failure or a null is taken as
//! farthest, so a broken metric misplaces
//! entries but never fails a write.

use std::sync::Arc;

use crate::engine::diskann::{self, CodeTable, Codes};
use crate::engine::hnsw::{self, Codec};
use crate::engine::spread::{Alone, Spread};
use crate::error::{Code, Result, SqlError};
use crate::kernels::{DistanceTerm, Kernels};
use crate::vector::metric::{COSINE, DOT, EUCLIDEAN, EUCLIDEAN_SQUARED, HAMMING, JACCARD, MANHATTAN, VectorMetric};
use crate::vector::quantizer::{CodeDistance, Codebook, Quantizer, Ranking};
use crate::vector::{Element, VectorRef, half_bits, single};

use super::Column;

/// A distance the engines compute with.
pub(crate) type Distance = Arc<dyn Fn(&[f32], &[f32]) -> f32 + Send + Sync>;

/// A distance of two vectors each given with its squared norm
/// (`vector::kernels::squared_norm`), which the engines keep with what they hold
/// and work out once for a query.
pub(crate) type NormedDistance = Arc<dyn Fn((&[f32], f32), (&[f32], f32)) -> f32 + Send + Sync>;

/// The distance of a metric that gave none, or failed. It is farthest,
/// and finite.
const FARTHEST: f32 = f32::MAX;
/// Half of one. An element of a BINARY vector at least this is a set bit.
const HALF: f32 = 0.5;
/// The bits of a byte.
const BYTE_BITS: usize = 8;
/// The highest bit of a byte, a BINARY vector's first element.
const HIGH_BIT: u8 = 0x80;

/// `metric` as a distance of two vectors of `column`'s shape, read as
/// `f32`s.
pub(crate) fn distance(metric: &Arc<dyn VectorMetric>, column: Column) -> Distance {
    match metric.name() {
        EUCLIDEAN_SQUARED => on(metric, |k, a, b| k.distance_f32(a, b, DistanceTerm::Square)),
        EUCLIDEAN => on(metric, |k, a, b| k.distance_f32(a, b, DistanceTerm::Square).sqrt()),
        DOT => on(metric, |k, a, b| -k.distance_f32(a, b, DistanceTerm::Dot)),
        MANHATTAN => on(metric, |k, a, b| k.distance_f32(a, b, DistanceTerm::Gap)),
        COSINE => on(metric, cosine),
        HAMMING => Arc::new(hamming),
        JACCARD => Arc::new(jaccard),
        _ => {
            let metric = Arc::clone(metric);
            Arc::new(move |a: &[f32], b: &[f32]| called(&*metric, column, (a, b)))
        }
    }
}

/// `measure` on the kernels `metric` sums on.
fn on(metric: &Arc<dyn VectorMetric>, measure: impl Fn(&dyn Kernels, &[f32], &[f32]) -> f32 + Send + Sync + 'static) -> Distance {
    let metric = Arc::clone(metric);
    Arc::new(move |a: &[f32], b: &[f32]| measure(metric.kernels(), a, b))
}

/// `metric` as DiskANN measures with it. It is `distance`, and of a
/// metric measured by norms, `normed` given the norms its node records
/// keep.
pub(crate) fn disk_metric(metric: &Arc<dyn VectorMetric>, column: Column) -> Arc<dyn diskann::Metric> {
    let batched = metric.batches().then(|| (Arc::clone(metric), column));
    Arc::new(DiskMetric { distance: distance(metric, column), normed: normed(metric), batched })
}

/// DiskANN's metric over a database metric.
struct DiskMetric {
    distance: Distance,
    normed: Option<NormedDistance>,
    /// A metric that measures many at once, as a plug-in's does, and the
    /// column's shape.
    batched: Option<(Arc<dyn VectorMetric>, Column)>,
}

impl diskann::Metric for DiskMetric {
    fn batches(&self) -> bool {
        self.batched.is_some()
    }
    fn distances(&self, a: &[f32], many: &[&[f32]]) -> Vec<f32> {
        match &self.batched {
            Some((metric, column)) => called_many(&**metric, *column, a, many),
            None => many.iter().map(|b| (self.distance)(a, b)).collect(),
        }
    }
    fn distance(&self, a: &[f32], b: &[f32]) -> f32 {
        (self.distance)(a, b)
    }
    fn normed(&self, a: diskann::Probe<'_>, b: diskann::Probe<'_>) -> f32 {
        match &self.normed {
            Some(normed) => normed(a, b),
            None => (self.distance)(a.0, b.0),
        }
    }
}

/// \[DESIGN\] (RULES.md D3930) Which of `metric`'s distances meet the
/// triangle inequality. EUCLIDEAN_SQUARED's square roots are EUCLIDEAN's,
/// and COSINE's are, but for a factor, the distances of the vectors taken
/// to the unit sphere. Any other meets it if it says it does and is
/// symmetric, as it says truly (R8.3).
pub(crate) fn ball(metric: &Arc<dyn VectorMetric>) -> hnsw::Ball {
    let p = metric.properties();
    match metric.name() {
        EUCLIDEAN_SQUARED => hnsw::Ball::Root,
        COSINE => hnsw::Ball::Chord,
        _ if p.triangle && p.symmetric && p.non_negative => hnsw::Ball::Distance,
        _ => hnsw::Ball::Unbounded,
    }
}

/// `metric` measured by norms the engines keep, for a metric that sums
/// them (COSINE), giving bit for bit `distance`'s distance. Any other
/// metric has none, and the engines measure it by `distance`.
pub(crate) fn normed(metric: &Arc<dyn VectorMetric>) -> Option<NormedDistance> {
    (metric.name() == COSINE).then(|| -> NormedDistance {
        let metric = Arc::clone(metric);
        Arc::new(move |a: (&[f32], f32), b: (&[f32], f32)| cosine_normed(metric.kernels(), a, b))
    })
}

/// COSINE of `a` and `b` given `a·a` and `b·b`, each summed as
/// `Kernels::cosine_f32` sums it, so the distance is `cosine`'s bit for
/// bit.
fn cosine_normed(kernels: &dyn Kernels, (a, aa): (&[f32], f32), (b, bb): (&[f32], f32)) -> f32 {
    let scale = (aa * bb).sqrt();
    if scale > 0.0_f32 { 1.0_f32 - kernels.distance_f32(a, b, DistanceTerm::Dot) / scale } else { 1.0_f32 }
}

/// COSINE, `1 - a·b / (|a| |b|)`. Of a zero vector, whose SQL distance is
/// null (R6.7), it is the middle of its range.
///
/// Its three sums are taken in one pass (`Kernels::cosine_f32`), each as
/// a separate sum would take it, so the distance is bit for bit the same.
fn cosine(kernels: &dyn Kernels, a: &[f32], b: &[f32]) -> f32 {
    let (aa, bb, ab) = kernels.cosine_f32(a, b);
    let scale = (aa * bb).sqrt();
    if scale > 0.0_f32 { 1.0_f32 - ab / scale } else { 1.0_f32 }
}

/// HAMMING, the count of elements that differ, bits of a BINARY column.
fn hamming(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).fold(0.0_f32, |n, (x, y)| if x.to_bits() == y.to_bits() { n } else { n + 1.0_f32 })
}

/// JACCARD of BINARY columns, `1 - |a ∧ b| / |a ∨ b|`, and 0 of two
/// vectors with no bit set.
fn jaccard(a: &[f32], b: &[f32]) -> f32 {
    let (both, either) = a.iter().zip(b).fold((0.0_f32, 0.0_f32), |(both, either), (x, y)| {
        let (p, q) = (*x >= HALF, *y >= HALF);
        (if p && q { both + 1.0_f32 } else { both }, if p || q { either + 1.0_f32 } else { either })
    });
    if either > 0.0_f32 { 1.0_f32 - both / either } else { 0.0_f32 }
}

/// A user-defined metric's distance of `a` and `b`, given in `column`'s
/// format.
fn called(metric: &dyn VectorMetric, column: Column, (a, b): (&[f32], &[f32])) -> f32 {
    let (left, right) = (packed(column.element, a), packed(column.element, b));
    let view = |bytes| VectorRef { element: column.element, dims: column.dims, norm: None, normalized: false, bytes, indices: None };
    match metric.distance(view(&left), view(&right)) {
        Ok(Some(d)) => Some(single(d)).filter(|d| d.is_finite()).unwrap_or(FARTHEST),
        Ok(None) | Err(_) => FARTHEST,
    }
}

/// A metric's distances from `a` to each of `many`, given in `column`'s
/// format, in one call. Each failure or null is farthest, and all are if
/// the call fails.
fn called_many(metric: &dyn VectorMetric, column: Column, a: &[f32], many: &[&[f32]]) -> Vec<f32> {
    let query = packed(column.element, a);
    let others: Vec<Vec<u8>> = many.iter().map(|b| packed(column.element, b)).collect();
    let view = |bytes| VectorRef { element: column.element, dims: column.dims, norm: None, normalized: false, bytes, indices: None };
    let candidates: Vec<VectorRef<'_>> = others.iter().map(|b| view(b)).collect();
    let got = metric.distances(view(&query), &candidates).ok().filter(|got| got.len() == many.len());
    got.map_or_else(
        || vec![FARTHEST; many.len()],
        |got| got.into_iter().map(|d| d.map(single).filter(|d| d.is_finite()).unwrap_or(FARTHEST)).collect(),
    )
}

/// `v`, read from a vector of format `element`, packed in that format
/// again. FLOAT64, which no index takes, is packed as FLOAT32.
fn packed(element: Element, v: &[f32]) -> Vec<u8> {
    match element {
        Element::Float32 | Element::Float64 => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        Element::Float16 => v.iter().flat_map(|x| half_bits(f64::from(*x)).to_le_bytes()).collect(),
        Element::Int8 => v.iter().map(|x| byte(*x)).collect(),
        Element::Binary => {
            let mut out = vec![0_u8; v.len().div_ceil(BYTE_BITS)];
            for (bits, chunk) in out.iter_mut().zip(v.chunks(BYTE_BITS)) {
                *bits = chunk.iter().zip(0_u32..).fold(0_u8, |b, (x, at)| if *x >= HALF { b | (HIGH_BIT >> at) } else { b });
            }
            out
        }
    }
}

/// The INT8 element `x`, a whole number in range as it was read.
fn byte(x: f32) -> u8 {
    let whole = crate::vector::integral(f64::from(x)).unwrap_or_default();
    i8::try_from(whole).unwrap_or_default().to_le_bytes().first().copied().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// DiskANN's codes
// ---------------------------------------------------------------------------

/// `quantizer` as DiskANN's. Its codebooks measure by `metric`, with
/// codes of `code_bytes` (0 for the quantizer's default).
pub(crate) fn disk_quantizer(
    quantizer: Arc<dyn Quantizer>,
    metric: Arc<dyn VectorMetric>,
    code_bytes: usize,
) -> Arc<dyn diskann::Quantizer> {
    Arc::new(DiskQuantizer { quantizer, metric, code_bytes })
}

/// A database quantizer as DiskANN's.
struct DiskQuantizer {
    quantizer: Arc<dyn Quantizer>,
    metric: Arc<dyn VectorMetric>,
    code_bytes: usize,
}

impl diskann::Quantizer for DiskQuantizer {
    fn train(&self, sample: &[f32], dims: usize, seed: u64) -> Result<Arc<dyn Codes>> {
        <Self as diskann::Quantizer>::train_spread(self, sample, dims, seed, &Alone)
    }
    fn train_spread(&self, sample: &[f32], dims: usize, seed: u64, spread: &dyn Spread) -> Result<Arc<dyn Codes>> {
        let book = trained(&*self.quantizer, (sample, dims), (self.code_bytes, seed), spread)?;
        Ok(Arc::new(DiskCodes { book, metric: Arc::clone(&self.metric) }))
    }
    fn read(&self, bytes: &[u8]) -> Result<Arc<dyn Codes>> {
        Ok(Arc::new(DiskCodes { book: self.quantizer.read(bytes)?, metric: Arc::clone(&self.metric) }))
    }
}

/// A codebook trained by `quantizer` on `sample`, vectors of `dims` one
/// after another, its passes measured by `spread` (RULES.md D1569).
fn trained(
    quantizer: &dyn Quantizer,
    (sample, dims): (&[f32], usize),
    (code_bytes, seed): (usize, u64),
    spread: &dyn Spread,
) -> Result<Box<dyn Codebook>> {
    let mut vectors = sample.chunks_exact(dims.max(1)).map(|v| Ok(v.to_vec()));
    let dims = u32::try_from(dims).map_err(|_| SqlError::new(Code::Api, "[DESIGN] a vector index's dimensions exceed a u32"))?;
    quantizer.train_spread(&mut vectors, dims, (code_bytes, seed), spread)
}

/// A database codebook as DiskANN's codes.
struct DiskCodes {
    book: Box<dyn Codebook>,
    metric: Arc<dyn VectorMetric>,
}

impl Codes for DiskCodes {
    fn code_bytes(&self) -> usize {
        self.book.code_bytes()
    }
    fn encode(&self, vector: &[f32], out: &mut [u8]) {
        self.book.encode(vector, out);
    }
    fn table<'a>(&'a self, query: &[f32]) -> Box<dyn CodeTable + 'a> {
        Box::new(Table(self.book.table(query, &*self.metric)))
    }
    fn write(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.book.write(&mut out);
        out
    }
}

/// A codebook's measure of one query, as DiskANN's.
struct Table<'a>(Box<dyn CodeDistance + 'a>);

impl CodeTable for Table<'_> {
    fn distance(&self, code: &[u8]) -> f32 {
        self.0.distance(code)
    }
}

// ---------------------------------------------------------------------------
// HNSW's and IVF's codecs
// ---------------------------------------------------------------------------

/// The quantizer HNSW and IVF keep codes of, by name. It is their own SQ8,
/// or a database quantizer's codebooks with codes of `code_bytes` (PQ_BYTES, 0
/// for the quantizer's default), which measure codes by `metric`, the
/// index's.
pub(crate) fn codec_quantizer(quantizer: Arc<dyn Quantizer>, metric: Arc<dyn VectorMetric>, code_bytes: usize) -> Arc<dyn hnsw::Quantizer> {
    if quantizer.name() == hnsw::SQ8 {
        return Arc::new(hnsw::Sq8);
    }
    Arc::new(CodecQuantizer { quantizer, metric, code_bytes })
}

/// A database quantizer as HNSW's and IVF's, the index's metric, and its
/// codes' bytes.
struct CodecQuantizer {
    quantizer: Arc<dyn Quantizer>,
    metric: Arc<dyn VectorMetric>,
    code_bytes: usize,
}

impl hnsw::Quantizer for CodecQuantizer {
    fn name(&self) -> &str {
        self.quantizer.name()
    }
    fn train(&self, sample: &[f32], dims: usize, seed: u64) -> Result<Arc<dyn Codec>> {
        <Self as hnsw::Quantizer>::train_spread(self, sample, dims, seed, &Alone)
    }
    fn train_spread(&self, sample: &[f32], dims: usize, seed: u64, spread: &dyn Spread) -> Result<Arc<dyn Codec>> {
        let book = trained(&*self.quantizer, (sample, dims), (self.code_bytes, seed), spread)?;
        Ok(Arc::new(BookCodec { book, metric: Arc::clone(&self.metric) }))
    }
    fn read(&self, bytes: &[u8], dims: usize) -> Result<Arc<dyn Codec>> {
        let book = self.quantizer.read(bytes)?;
        if usize::try_from(book.dims()).ok() != Some(dims) {
            return Err(SqlError::new(Code::Corrupt, "[DESIGN] a vector index's codebook is of other dimensions"));
        }
        Ok(Arc::new(BookCodec { book, metric: Arc::clone(&self.metric) }))
    }
}

/// A database codebook as a codec, and the index's metric it measures
/// codes by.
struct BookCodec {
    book: Box<dyn Codebook>,
    metric: Arc<dyn VectorMetric>,
}

impl Codec for BookCodec {
    fn code_bytes(&self) -> usize {
        self.book.code_bytes()
    }
    fn encode(&self, vector: &[f32], out: &mut [u8]) {
        self.book.encode(vector, out);
    }
    fn decode(&self, code: &[u8], out: &mut [f32]) {
        self.book.decode_into(code, out);
    }
    fn write(&self, out: &mut Vec<u8>) {
        self.book.write(out);
    }
    /// \[DESIGN\] (RULES.md D2790) The codebook's own measure of codes, its
    /// table, where it ranks as the metric does. Where the table would
    /// only decode each code and ask the metric, the search decodes into
    /// its own buffer instead, which allocates nothing.
    fn scorer<'a>(&'a self, q: &[f32], _metric: &hnsw::Metric) -> Option<hnsw::Scorer<'a>> {
        let units = match self.book.ranks(&*self.metric) {
            Ranking::Metric => true,
            Ranking::Order => false,
            Ranking::Decoded => return None,
        };
        Some(hnsw::Scorer { score: Box::new(BookScore(self.book.table(q, &*self.metric))), units })
    }
}

/// A codebook's measure of one query's codes, as HNSW's and IVF's.
struct BookScore<'a>(Box<dyn CodeDistance + 'a>);

impl hnsw::CodeScore for BookScore<'_> {
    fn distance(&self, code: &[u8], _norm: f32) -> f32 {
        let d = self.0.distance(code);
        if d.is_finite() { d } else { f32::INFINITY }
    }
}

#[cfg(test)]
mod tests;
