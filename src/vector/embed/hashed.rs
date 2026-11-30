//! \[EXTENSION\] The built-in models, by feature hashing (Weinberger,
//! Dasgupta, Langford, Smola and Attenberg, "Feature Hashing for Large
//! Scale Multitask Learning", ICML 2009). A text's tokens, and each run
//! of up to `ngrams` tokens, are its features. A feature's hash picks its
//! dimension, and for a dense vector a second hash bit picks its sign. So
//! collisions cancel on average, and the inner product of two vectors is
//! an unbiased estimate of that of their feature counts (§2 of the
//! paper).
//!
//! * HASH_DENSE has 384 FLOAT32 dimensions. Its features are tokens and
//!   pairs of them, each +1 or -1, and the vector is made of norm 1, so
//!   COSINE and DOT agree.
//! * HASH_SPARSE has a SPARSE vocabulary of 2^20. Its features are tokens
//!   alone, each weighted 1 + ln(count), and the vector is of norm 1. It
//!   serves lexical search through an inverted index.
//!
//! A token is a run of letters and digits, in lower case. Equal texts
//! give equal vectors on every machine, as the hash is XXH3-128
//! of the feature's UTF-8 with a fixed seed, and sums run in token order.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::bind::DIMENSIONS;
use super::{Embedder, ModelShape, configure_shape, number_option};
use crate::catalog::ModelOption;
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_128_halves;
use crate::vector::chunk::Span;
use crate::vector::{Element, Layout, Vector};

/// The dense model's name.
pub const HASH_DENSE: &str = "HASH_DENSE";
/// Its dimensions, as small sentence models have.
pub const HASH_DENSE_DIMS: u32 = 384;
/// The sparse model's name.
pub const HASH_SPARSE: &str = "HASH_SPARSE";
/// Its vocabulary.
pub const HASH_SPARSE_DIMS: u32 = 1 << 20;
/// \[DESIGN\] The seed of every feature's hash, fixed for all time.
const SEED: u64 = 0x454d_4244;
/// What parts the tokens of an n-gram in its hashed bytes.
const JOINER: u8 = 0x1f;
/// The most tokens an n-gram has.
pub const MOST_NGRAMS: usize = 4;
/// The option of the most tokens an n-gram has.
pub const NGRAMS: &str = "NGRAMS";

/// \[EXTENSION\] A feature-hashing model.
#[derive(Debug, Clone)]
pub struct HashedEmbedder {
    name: String,
    shape: ModelShape,
    ngrams: usize,
}

impl HashedEmbedder {
    /// A model `name` of `dims` dimensions, dense or sparse, its features
    /// runs of 1 to `ngrams` tokens (at most `MOST_NGRAMS`).
    pub fn new(name: &str, dims: u32, layout: Layout, ngrams: usize) -> HashedEmbedder {
        let shape = ModelShape { dims: dims.max(1), element: Element::Float32, layout };
        HashedEmbedder { name: name.to_uppercase(), shape, ngrams: ngrams.clamp(1, MOST_NGRAMS) }
    }

    /// HASH_DENSE.
    pub fn dense() -> HashedEmbedder {
        HashedEmbedder::new(HASH_DENSE, HASH_DENSE_DIMS, Layout::Dense, 2)
    }

    /// HASH_SPARSE.
    pub fn sparse() -> HashedEmbedder {
        HashedEmbedder::new(HASH_SPARSE, HASH_SPARSE_DIMS, Layout::Sparse, 1)
    }

    /// Each feature of `text`, as its dimension and, for a dense model,
    /// its sign.
    fn features(&self, text: &str) -> Vec<(u32, bool)> {
        let chars: Vec<char> = text.chars().collect();
        let tokens: Vec<String> = token_spans(&chars).iter().map(|&(from, to)| lowered(&chars, (from, to))).collect();
        let mut out = Vec::new();
        for n in 1..=self.ngrams {
            for run in tokens.windows(n) {
                let joined: Vec<&[u8]> = run.iter().map(String::as_bytes).collect();
                let bytes = joined.join(&JOINER);
                let (low, high) = xxh3_128_halves(&bytes, SEED);
                let dim = u32::try_from(low.rem_euclid(u64::from(self.shape.dims))).unwrap_or(0);
                out.push((dim, high & 1 == 1));
            }
        }
        out
    }

    /// The vector of `text`.
    fn vector(&self, text: &str) -> Result<Vector> {
        let features = self.features(text);
        match self.shape.layout {
            Layout::Dense => {
                let mut sums = vec![0.0_f64; usize::try_from(self.shape.dims).unwrap_or(0)];
                for (dim, negative) in features {
                    let sign = if negative { -1.0_f64 } else { 1.0_f64 };
                    usize::try_from(dim).ok().and_then(|d| sums.get_mut(d)).into_iter().for_each(|slot| *slot += sign);
                }
                Vector::dense(Element::Float32, normalized(sums))
            }
            Layout::Sparse => {
                let mut counts: BTreeMap<u32, u32> = BTreeMap::new();
                for (dim, _) in features {
                    let count = counts.entry(dim).or_insert(0);
                    *count = count.saturating_add(1);
                }
                let (dims, weights): (Vec<u32>, Vec<f64>) = counts.into_iter().map(|(d, c)| (d, 1.0_f64 + f64::from(c).ln())).unzip();
                Vector::sparse(Element::Float32, self.shape.dims, dims.into_iter().zip(normalized(weights)).collect())
            }
        }
    }
}

/// `values` of norm 1, or as they are if all are 0.
fn normalized(values: Vec<f64>) -> Vec<f64> {
    let norm = values.iter().map(|v| v * v).sum::<f64>().sqrt();
    if norm > 0.0_f64 { values.into_iter().map(|v| v / norm).collect() } else { values }
}

/// The token of `span`, in lower case.
fn lowered(chars: &[char], (from, to): Span) -> String {
    chars.get(from..to).unwrap_or_default().iter().flat_map(|c| c.to_lowercase()).collect()
}

/// The spans of the tokens of `chars`, its runs of letters and digits.
pub fn token_spans(chars: &[char]) -> Vec<Span> {
    let mut out = Vec::new();
    let mut start = None;
    for (at, c) in chars.iter().enumerate() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                out.push((from, at));
                start = None;
            }
            (true, Some(_)) | (false, None) => {}
        }
    }
    if let Some(from) = start {
        out.push((from, chars.len()));
    }
    out
}

impl Embedder for HashedEmbedder {
    fn name(&self) -> &str {
        &self.name
    }
    fn shape(&self) -> ModelShape {
        self.shape
    }
    fn tokens(&self, text: &str) -> Vec<Span> {
        token_spans(&text.chars().collect::<Vec<_>>())
    }
    /// DIMENSIONS sets its dimensions and NGRAMS the most tokens of its
    /// features, 1 to `MOST_NGRAMS`. FORMAT and LAYOUT must agree with it.
    fn configured(&self, options: &[ModelOption]) -> Result<Option<Arc<dyn Embedder>>> {
        let mut made = self.clone();
        for o in options {
            match o.name.as_str() {
                DIMENSIONS => made.shape.dims = number_option(o)?.max(1),
                NGRAMS => {
                    let n = usize::try_from(number_option(o)?).unwrap_or(0);
                    if !(1..=MOST_NGRAMS).contains(&n) {
                        return Err(SqlError::new(Code::SyntaxRule, format!("[EXTENSION] {NGRAMS} is 1 to {MOST_NGRAMS}, not {n}")));
                    }
                    made.ngrams = n;
                }
                _ => {
                    configure_shape(made.shape, std::slice::from_ref(o))?;
                }
            }
        }
        Ok(Some(Arc::new(made)))
    }
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vector>> {
        texts.iter().map(|text| self.vector(text)).collect()
    }
}
