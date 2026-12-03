//! \[EXTENSION\] BQ, binary quantization (vector_standard §7.2). A code
//! has a bit a dimension, set where the value is above that dimension's
//! mean in the sample. So a code is a 32nd of FLOAT32. Codes are ranked by
//! Hamming distance from the query's own code, which is vector_standard's
//! "Hamming pre-ranking", and a re-rank corrects it. It ranks codes for
//! the metrics of nearness in space and for HAMMING, never for JACCARD or
//! a metric a user defines, which are measured on the decoded vectors
//! instead (RULES.md D2790). A code decodes to each dimension's mean plus
//! or minus its mean absolute deviation.

use super::float;
use super::kernels::bits;
use super::quantizer::{
    BQ, CODEBOOK_VERSION, CodeDistance, Codebook, Decoding, Quantizer, Ranking, bad_codebook, collect, floats, measure, training, word_at,
};
use crate::error::Result;
use crate::vector::metric::{HAMMING, VectorMetric};

/// The bytes of a codebook's header, its version and dimension count.
const HEADER: usize = 5;
/// The bit of the first dimension in a code byte.
const HIGH_BIT: u8 = 0x80;

/// The place of FLOAT32's sign bit.
const SIGN_SHIFT: u32 = 31;

/// The BQ quantizer.
#[derive(Debug, Clone, Copy)]
pub struct BinaryQuantizer;

/// A trained BQ codebook, each dimension's mean and mean absolute
/// deviation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BinaryCodebook {
    mean: Vec<f32>,
    spread: Vec<f32>,
}

/// The bytes of a code of `width` bits.
fn code_len(width: usize) -> usize {
    width.div_ceil(8)
}

fn mean_of(vectors: &[Vec<f32>], width: usize, of: impl Fn(usize, f32) -> f64) -> Vec<f32> {
    let mut sums = vec![0.0_f64; width];
    for v in vectors {
        for (d, (sum, x)) in sums.iter_mut().zip(v).enumerate() {
            *sum += of(d, *x);
        }
    }
    let n = float::count(vectors.len());
    sums.into_iter().map(|s| super::single(s / n)).collect()
}

impl Quantizer for BinaryQuantizer {
    fn name(&self) -> &'static str {
        BQ
    }

    fn train(
        &self,
        sample: &mut dyn Iterator<Item = Result<Vec<f32>>>,
        dims: u32,
        code_bytes: usize,
        _seed: u64,
    ) -> Result<Box<dyn Codebook>> {
        let vectors = collect(sample, dims)?;
        let width = usize::try_from(dims).unwrap_or_default();
        if code_bytes != 0 && code_bytes != code_len(width) {
            return Err(training("BQ codes are a bit a dimension"));
        }
        let mean = mean_of(&vectors, width, |_, x| f64::from(x));
        let spread = mean_of(&vectors, width, |d, x| (f64::from(x) - f64::from(mean.get(d).copied().unwrap_or_default())).abs());
        Ok(Box::new(BinaryCodebook { mean, spread }))
    }

    fn read(&self, bytes: &[u8]) -> Result<Box<dyn Codebook>> {
        let (Some(&CODEBOOK_VERSION), Some(dims)) = (bytes.first(), word_at(bytes, 1)) else { return Err(bad_codebook(BQ)) };
        let width = usize::try_from(dims).map_err(|_| bad_codebook(BQ))?;
        let all = floats(bytes.get(HEADER..).unwrap_or_default());
        if bytes.len() != HEADER.saturating_add(width.saturating_mul(8)) {
            return Err(bad_codebook(BQ));
        }
        let (mean, spread) = all.split_at(width.min(all.len()));
        Ok(Box::new(BinaryCodebook { mean: mean.to_vec(), spread: spread.to_vec() }))
    }
}

/// \[DESIGN\] (RULES.md D2790) Whether the Hamming distance of codes ranks
/// them as `metric` ranks the vectors they stand for, near enough. A
/// vector on the query's side of more dimensions' means is nearer by each
/// metric of nearness in space, and of a BINARY column the code is the
/// vector's own bits. JACCARD divides by the bits either vector sets,
/// which a count of differing bits does not follow, and a user-defined
/// metric may rank by anything.
fn hamming_ranks(metric: &dyn VectorMetric) -> bool {
    measure(metric).is_some() || metric.name() == HAMMING
}

/// A query's own code, against which codes are counted.
struct Table {
    code: Vec<u8>,
}

impl CodeDistance for Table {
    fn distance(&self, code: &[u8]) -> f32 {
        let differ = bits(&self.code, code, |p, q| p ^ q);
        f32::from(u16::try_from(differ).unwrap_or(u16::MAX))
    }
}

impl Codebook for BinaryCodebook {
    fn code_bytes(&self) -> usize {
        code_len(self.mean.len())
    }

    fn dims(&self) -> u32 {
        u32::try_from(self.mean.len()).unwrap_or_default()
    }

    fn encode(&self, v: &[f32], out: &mut [u8]) {
        out.fill(0);
        for (d, (x, m)) in v.iter().zip(&self.mean).enumerate() {
            let bit = u32::try_from(d & 7).unwrap_or_default();
            if let Some(byte) = out.get_mut(d >> 3_u32)
                && x > m
            {
                *byte |= HIGH_BIT >> bit;
            }
        }
    }

    fn decode(&self, code: &[u8], out: &mut Vec<f32>) {
        out.clear();
        out.resize(self.mean.len(), 0.0_f32);
        self.decode_into(code, out);
    }

    /// Eight dimensions a code byte, highest bit first, so a search
    /// decoding the pool it keeps (D2790) tests no index a dimension. A
    /// clear bit flips the sign bit of its spread, which subtracts it
    /// exactly, and whole bytes go eight dimensions at once, as a loop of
    /// a bit test and a choice a dimension cost the pool most of its
    /// decoding.
    fn decode_into(&self, code: &[u8], out: &mut [f32]) {
        let dims = out.len().min(self.mean.len()).min(self.spread.len());
        let (Some(out), Some(mean), Some(spread)) = (out.get_mut(..dims), self.mean.get(..dims), self.spread.get(..dims)) else {
            return;
        };
        let mut bytes = code.iter().copied().chain(std::iter::repeat(0));
        let ((outs, out_rest), (means, mean_rest), (spreads, spread_rest)) =
            (out.as_chunks_mut::<8>(), mean.as_chunks::<8>(), spread.as_chunks::<8>());
        for ((o8, m8), s8) in outs.iter_mut().zip(means).zip(spreads) {
            spread_by(flips(bytes.next().unwrap_or_default()), o8, (m8.as_slice(), s8.as_slice()));
        }
        spread_by(flips(bytes.next().unwrap_or_default()), out_rest, (mean_rest, spread_rest));
    }

    fn ranks(&self, metric: &dyn VectorMetric) -> Ranking {
        if hamming_ranks(metric) { Ranking::Order } else { Ranking::Decoded }
    }

    fn table<'a>(&'a self, query: &[f32], metric: &'a dyn VectorMetric) -> Box<dyn CodeDistance + 'a> {
        if !hamming_ranks(metric) {
            return Box::new(Decoding::new(self, query, metric));
        }
        let mut code = vec![0_u8; self.code_bytes()];
        self.encode(query, &mut code);
        Box::new(Table { code })
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.push(CODEBOOK_VERSION);
        out.extend_from_slice(&self.dims().to_le_bytes());
        out.extend(self.mean.iter().chain(&self.spread).flat_map(|x| x.to_le_bytes()));
    }
}

/// The sign bits that negate the spreads of a code byte's eight
/// dimensions whose bits are clear.
fn flips(byte: u8) -> [u32; 8] {
    std::array::from_fn(|bit| u32::from(byte & (HIGH_BIT >> bit) == 0) << SIGN_SHIFT)
}

/// Each of `out` its mean plus its spread, the spread's sign bit flipped
/// by `flips`.
fn spread_by(flips: [u32; 8], out: &mut [f32], (mean, spread): (&[f32], &[f32])) {
    for (((o, m), s), flip) in out.iter_mut().zip(mean).zip(spread).zip(flips) {
        *o = m + f32::from_bits(s.to_bits() ^ flip);
    }
}
