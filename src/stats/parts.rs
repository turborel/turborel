//! \[DESIGN\] Parts statistics are built of. Each is over one column's
//! values, so an engine may feed them a row at a time or a column at a
//! time (RULES.md D31).
//!
//! * `HyperLogLog` counts distinct values by a sketch (Flajolet, Fusy,
//!   Gandouet and Meunier, "HyperLogLog: the analysis of a near-optimal
//!   cardinality estimation algorithm", AofA 2007). It has 4,096
//!   registers, which give a standard error of 1.04 / 64, about 1.6%.
//! * `Reservoir` keeps a uniform sample of a column's values by Vitter's
//!   Algorithm R ("Random sampling with a reservoir", ACM TOMS 11(1),
//!   1985). Its random choices come from a fixed seed, so the same values
//!   always give the same sample. A character string is kept as its first
//!   `SAMPLED_CHARACTERS` characters, and a binary string as its first
//!   `SAMPLED_OCTETS` octets. So a column of long values takes no more
//!   memory to sample than one of short ones, and a histogram of them
//!   places a value by its prefix.
//! * `Histogram` is an equi-depth histogram of a sample.
//!
//! Values are hashed by their normalized form (`Value::norm`), so values SQL
//! compares equal count once.

use std::cmp::Ordering;
use std::hash::BuildHasher;

use crate::hash::xxhash::Xxh3BuildHasher;
use crate::value::{Value, compare};

/// \[DESIGN\] Bits of a hash choosing a sketch's register, for 4,096
/// registers. It is fixed, not a setting (RULES.md D36), because it is the
/// shape of a sketch that is kept as made and merged with others alike.
const REGISTER_BITS: u32 = 12;
/// The most a register's rank can be, the hash's bits past the register's
/// plus one.
const MAX_RANK: u32 = u64::BITS - REGISTER_BITS + 1;
/// \[DESIGN\] Values a sample keeps, by default.
pub const SAMPLE_VALUES: usize = 10_000;
/// \[DESIGN\] Buckets of a histogram, by default.
pub const BUCKETS: usize = 100;
/// \[DESIGN\] The most characters of a character string a sample keeps.
/// They are enough to tell apart the values of most columns, and few
/// enough that a sample of `SAMPLE_VALUES` long strings stays small.
pub const SAMPLED_CHARACTERS: usize = 64;
/// \[DESIGN\] The most octets of a binary string a sample keeps, as many
/// as `SAMPLED_CHARACTERS`.
pub const SAMPLED_OCTETS: u32 = 64;

/// How a column's values are sampled. It gives the most a sample keeps,
/// and the buckets of the histogram drawn from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sampling {
    /// The most values a sample keeps.
    pub values: usize,
    /// The buckets of a histogram.
    pub buckets: usize,
}

impl Default for Sampling {
    fn default() -> Self {
        Sampling { values: SAMPLE_VALUES, buckets: BUCKETS }
    }
}

/// The seed of a sample's random choices.
pub const SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// A count of things as an `f64`, exact up to 2^53 and the nearest `f64`
/// past it, never a bound it stops at (RULES.md D1166). A sum of bytes
/// past 2^32 divided by its rows is then their mean width.
pub fn count(n: u64) -> f64 {
    let high = u32::try_from(n >> 32_u32).unwrap_or(u32::MAX);
    let low = u32::try_from(n & u64::from(u32::MAX)).unwrap_or(u32::MAX);
    f64::from(high) * 4_294_967_296.0_f64 + f64::from(low)
}

/// A HyperLogLog sketch of the distinct non-null values added to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyperLogLog {
    registers: Vec<u8>,
}

impl Default for HyperLogLog {
    fn default() -> Self {
        HyperLogLog { registers: vec![0; 1 << REGISTER_BITS] }
    }
}

impl HyperLogLog {
    /// An empty sketch.
    pub fn new() -> HyperLogLog {
        HyperLogLog::default()
    }

    /// Adds `value`. NULL is not a value, and is not counted.
    pub fn add(&mut self, value: &Value) {
        if value.is_null() {
            return;
        }
        self.add_hash(Xxh3BuildHasher::default().hash_one(value.norm()));
    }

    /// Adds a value given as `bytes`, the same bytes for the same value,
    /// such as a key of several values taken as one.
    pub fn add_bytes(&mut self, bytes: &[u8]) {
        self.add_hash(hash_of(bytes));
    }

    /// Adds the value whose hash is `hash`.
    fn add_hash(&mut self, hash: u64) {
        let (register, rank) = placed(hash);
        if let Some(r) = self.registers.get_mut(register) {
            *r = (*r).max(rank);
        }
    }

    /// Adds every value `other` has had added, as if added to this sketch.
    pub fn merge(&mut self, other: &HyperLogLog) {
        for (r, o) in self.registers.iter_mut().zip(&other.registers) {
            *r = (*r).max(*o);
        }
    }

    /// The estimated number of distinct values. It is the harmonic mean of
    /// the registers, corrected by linear counting while registers are
    /// empty.
    pub fn estimate(&self) -> f64 {
        estimate_of(&self.registers)
    }
}

/// The registers of a sketch.
pub const REGISTERS: usize = 1 << REGISTER_BITS;

/// The register a value of hash `hash` falls in, and the rank it may raise
/// it to. The hash's top bits choose the register. The leading zeros of
/// the rest, plus one, are the rank.
pub fn placed(hash: u64) -> (usize, u8) {
    let register = usize::try_from(hash >> (u64::BITS - REGISTER_BITS)).unwrap_or_default();
    let rank = (hash << REGISTER_BITS).leading_zeros().saturating_add(1).min(MAX_RANK);
    (register, u8::try_from(rank).unwrap_or(u8::MAX))
}

/// The hash a sketch takes of a value given as `bytes`. It is XXH3-64 of
/// them, the same on every machine, because an index's sketch is kept.
pub fn hash_of(bytes: &[u8]) -> u64 {
    crate::hash::xxhash::xxh3_64(bytes)
}

/// The estimated number of distinct values of a sketch of `registers`.
pub fn estimate_of(registers: &[u8]) -> f64 {
    let m = count(u64::try_from(registers.len()).unwrap_or(u64::MAX));
    let alpha = 0.721_3_f64 / (1.0_f64 + 1.079_f64 / m);
    let sum: f64 = registers.iter().map(|&r| 0.5_f64.powi(i32::from(r))).sum();
    let raw = alpha * m * m / sum;
    let empty = count(registers.iter().map(|&r| u64::from(r == 0)).sum());
    if raw <= 2.5 * m && empty > 0.0 { m * (m / empty).ln() } else { raw }
}

/// A uniform sample of the non-null values added, at most `most`.
#[derive(Debug, Clone)]
pub struct Reservoir {
    values: Vec<Value>,
    most: usize,
    seen: u64,
    random: u64,
}

impl Default for Reservoir {
    fn default() -> Self {
        Reservoir::keeping(SAMPLE_VALUES)
    }
}

impl Reservoir {
    /// An empty sample of at most `SAMPLE_VALUES`.
    pub fn new() -> Reservoir {
        Reservoir::default()
    }

    /// An empty sample of at most `most` values.
    pub fn keeping(most: usize) -> Reservoir {
        Reservoir { values: Vec::new(), most, seen: 0, random: SEED }
    }

    /// Adds `value`. NULL is not sampled. By Algorithm R, the n-th value
    /// replaces a kept one with chance `most` / n, so every value is kept
    /// with the same chance.
    pub fn add(&mut self, value: &Value) {
        if value.is_null() {
            return;
        }
        self.seen = self.seen.saturating_add(1);
        if self.values.len() < self.most {
            self.values.push(sampled(value));
            return;
        }
        let pick = xorshift(&mut self.random).checked_rem(self.seen).unwrap_or_default();
        if let Some(kept) = usize::try_from(pick).ok().and_then(|i| self.values.get_mut(i)) {
            *kept = sampled(value);
        }
    }

    /// The values kept, in ascending order.
    pub fn into_sorted(self) -> Vec<Value> {
        let mut values = self.values;
        values.sort_by(|a, b| compare(a, b).unwrap_or(Ordering::Equal));
        values
    }
}

/// `value` as a sample keeps it. A character string keeps its first
/// `SAMPLED_CHARACTERS` characters, and a binary string its first
/// `SAMPLED_OCTETS` octets, which compare no greater than it. A large
/// object keeps none, and any other value is kept whole.
pub fn sampled(value: &Value) -> Value {
    match value {
        Value::Char(s) => match s.char_indices().nth(SAMPLED_CHARACTERS) {
            Some((end, _)) => Value::Char(s.get(..end).unwrap_or_default().into()),
            None => value.clone(),
        },
        Value::Binary(b) => {
            if b.len() > SAMPLED_OCTETS {
                Value::Binary(b.substring(1, SAMPLED_OCTETS))
            } else {
                value.clone()
            }
        }
        // [DESIGN] A large object is kept as the empty one of its kind.
        // None is compared but for equality, so no histogram orders them,
        // and a kept sample holds no version of a table read (RULES.md D79).
        Value::Lob(l) => Value::Lob(crate::value::lob::Lob::empty(l.kind())),
        Value::Null
        | Value::Exact(_)
        | Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_)
        | Value::Array(_)
        | Value::Multiset(_)
        | Value::Structured(_)
        | Value::Reference(_)
        | Value::Row(_)
        | Value::Json(_)
        | Value::Extension(_)
        | Value::Xml(_) => value.clone(),
    }
}

/// The next of the xorshift sequence `state` holds. It is random enough to
/// sample by, and the same every time from the same seed.
pub fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13_u32;
    *state ^= *state >> 7_u32;
    *state ^= *state << 17_u32;
    *state
}

/// An equi-depth histogram. Its bounds are such that each bucket between
/// two holds as many of the values sampled.
#[derive(Debug, Clone, Default)]
pub struct Histogram {
    bounds: Vec<Value>,
}

/// A value as a number on a line, for interpolating within a bucket, as
/// its kind places it.
fn position(value: &Value) -> Option<f64> {
    value.kind()?.position(value)
}

/// \[DESIGN\] The characters past a bucket's common prefix by which a
/// string is placed within it. Four place a string within a bucket of
/// letters to about a part in 27^4.
const PLACED_CHARACTERS: usize = 4;

/// Where the string `value` lies between the strings `low` and `high`, a
/// bucket's bounds, from 0 to 1, if all three are strings. The first
/// `PLACED_CHARACTERS` characters of each past the bounds' common prefix
/// are read as the digits of a fraction. Each digit is the character's
/// place in the range the bounds' characters span (`span`), and the end of
/// a string is the least digit. The range is that of the bounds alone, so
/// a string and the next prefix past it are placed alike. So a range of
/// strings narrower than a bucket, such as a LIKE's prefix, keeps its part
/// of the bucket.
fn string_within(low: &Value, high: &Value, value: &Value) -> Option<f64> {
    let (Value::Char(l), Value::Char(h), Value::Char(v)) = (low, high, value) else { return None };
    let common = l.chars().zip(h.chars()).take_while(|(a, b)| a == b).count();
    let past = |s: &str| s.chars().skip(common).take(PLACED_CHARACTERS).map(u32::from).collect::<Vec<u32>>();
    let (l, h, v) = (past(l), past(h), past(v));
    let (least, most) = span(l.iter().chain(&h).copied())?;
    // Digits run from 1 up to the span's width, and 0 is the end of a
    // string.
    let width = most.saturating_sub(least).saturating_add(1);
    let base = f64::from(width.saturating_add(1));
    let digit = |c: u32| f64::from(c.clamp(least, most).saturating_sub(least).saturating_add(1));
    let fraction = |d: &[u32]| d.iter().rev().fold(0.0_f64, |f, &c| (f + digit(c)) / base);
    let (l, h, v) = (fraction(&l), fraction(&h), fraction(&v));
    (h > l).then(|| ((v - l) / (h - l)).clamp(0.0, 1.0))
}

/// The least and greatest of `chars`, widened to the digits, the small
/// letters or the capitals when they lie among one of those.
fn span(chars: impl Iterator<Item = u32>) -> Option<(u32, u32)> {
    let (mut least, mut most) = (u32::MAX, 0_u32);
    for c in chars {
        least = least.min(c);
        most = most.max(c);
    }
    if least > most {
        return None;
    }
    let class =
        [('0', '9'), ('a', 'z'), ('A', 'Z')].into_iter().map(|(a, z)| (u32::from(a), u32::from(z))).find(|&(a, z)| a <= least && most <= z);
    Some(class.unwrap_or((least, most)))
}

impl Histogram {
    /// The histogram of `sorted`, non-null values in ascending order, of
    /// at most `buckets` buckets.
    pub fn of_sorted(sorted: &[Value], buckets: usize) -> Histogram {
        let Some(last) = sorted.len().checked_sub(1) else { return Histogram::default() };
        let buckets = buckets.max(1).min(sorted.len());
        let bounds =
            (0..=buckets).filter_map(|b| sorted.get(b.saturating_mul(last).checked_div(buckets).unwrap_or_default()).cloned()).collect();
        Histogram { bounds }
    }

    /// The histogram of `bounds`, ascending, each bucket between two of
    /// them holding as many values. An engine of a plug-in gives it so
    /// (RULES.md D278).
    pub fn of_bounds(bounds: Vec<Value>) -> Histogram {
        Histogram { bounds }
    }

    /// Its bounds, ascending.
    pub fn bounds(&self) -> &[Value] {
        &self.bounds
    }

    /// The fraction of the values below `value`, if the histogram has any.
    /// It counts the whole buckets below it, and a share of its own bucket.
    /// That share is interpolated between the bounds for a kind with a
    /// position (`SqlType::position`), such as numbers, datetimes and
    /// intervals. Strings are placed by their characters past the bounds'
    /// common prefix (`string_within`), and other values take half.
    pub fn below(&self, value: &Value) -> Option<f64> {
        let (first, last) = (self.bounds.first()?, self.bounds.last()?);
        let buckets = self.bounds.len().saturating_sub(1);
        if buckets == 0 || compare(value, first) != Some(Ordering::Greater) {
            return Some(0.0);
        }
        if compare(value, last) == Some(Ordering::Greater) {
            return Some(1.0);
        }
        // The bucket whose upper bound is the first not below the value.
        let upper = self.bounds.iter().position(|b| compare(b, value) != Some(Ordering::Less)).unwrap_or(buckets);
        let lower = upper.saturating_sub(1);
        let span = match (self.bounds.get(lower).and_then(position), self.bounds.get(upper).and_then(position), position(value)) {
            (Some(l), Some(h), Some(v)) => Some((l, h, v)),
            (None, _, _) | (_, None, _) | (_, _, None) => None,
        };
        let within = span
            .filter(|(l, h, _)| h > l)
            .map(|(l, h, v)| ((v - l) / (h - l)).clamp(0.0, 1.0))
            .or_else(|| self.bounds.get(lower).zip(self.bounds.get(upper)).and_then(|(l, h)| string_within(l, h, value)))
            .unwrap_or(0.5_f64);
        let index = |n: usize| count(u64::try_from(n).unwrap_or(u64::MAX));
        Some(((index(lower) + within) / index(buckets)).clamp(0.0, 1.0))
    }
}
