//! \[DESIGN\] What a test reads of everything an index holds, built with
//! the feature `test-hooks` alone (RULES.md D1529). An index built on many
//! threads is shown to hold what one built on one holds by these, not by
//! the queries it answers, which see only what they reach, nor by its
//! count of entries, which may match while the entries differ.
//!
//! An index of a B-link tree gives each record of its tree, its key's and
//! value's bytes. An approximate one gives each row and the vector it
//! holds, as its graph or lists may differ by the order entries came in,
//! and the invariants of its structure that it finds broken. Any other
//! gives the entries of its own search of every entry.

use std::fmt::Write;
use std::ops::Bound;

use super::Entries;
use crate::engine::tree::{BLinkTree, Direction};
use crate::error::Result;

/// Everything an index holds, as lines a test compares, and each
/// invariant of its structure found broken.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contents {
    /// Each entry, record or held vector, one line each, sorted.
    pub entries: Vec<String>,
    /// Each invariant found broken, none of a sound structure.
    pub broken: Vec<String>,
}

impl Contents {
    /// Contents of `entries`, sorted, and `broken`.
    pub fn of(mut entries: Vec<String>, broken: Vec<String>) -> Contents {
        entries.sort_unstable();
        Contents { entries, broken }
    }

    /// These contents and `other`'s, each line of `other` marked `part`,
    /// as an index of two parts gives both.
    #[must_use]
    pub fn and(mut self, part: &str, other: Contents) -> Contents {
        self.entries.extend(other.entries.into_iter().map(|e| format!("{part} {e}")));
        self.broken.extend(other.broken.into_iter().map(|b| format!("{part} {b}")));
        Contents::of(self.entries, self.broken)
    }
}

/// The bytes `bytes` as hexadecimal digits.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        // Writing to a `String` cannot fail.
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Every record of `tree`, its key's bytes and its value's.
///
/// # Errors
///
/// The tree's.
pub(crate) fn of_tree(tree: &BLinkTree) -> Result<Contents> {
    let records = tree.scan(Bound::Unbounded, Bound::Unbounded, Direction::Forward);
    let lines = records.map(|record| record.map(|(key, value)| format!("{} {}", hex(&key), hex(&value)))).collect::<Result<_>>()?;
    Ok(Contents::of(lines, Vec::new()))
}

/// The entries `entries` of a search of every entry.
///
/// # Errors
///
/// The search's.
pub(crate) fn of_entries(entries: Entries) -> Result<Contents> {
    let lines = entries.map(|entry| entry.map(|(key, row)| format!("{key:?} {row:?}"))).collect::<Result<_>>()?;
    Ok(Contents::of(lines, Vec::new()))
}

/// Each row and its vector in `held`, a vector as its floats' bits, so
/// two alike to the bit are one line.
pub(crate) fn of_vectors(held: Vec<(u64, Vec<f32>)>, broken: Vec<String>) -> Contents {
    let lines = held
        .into_iter()
        .map(|(row, vector)| {
            let bits: Vec<String> = vector.iter().map(|x| format!("{:08x}", x.to_bits())).collect();
            format!("{row} {}", bits.join(" "))
        })
        .collect();
    Contents::of(lines, broken)
}
