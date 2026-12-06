//! \[EXTENSION\] A row's key in the keyspace a spanning database's ranges
//! divide (RULES.md D3771). The keyspace is bytes, compared as unsigned
//! bytes from the first, as a range's bounds are (RULES.md D3612). A row's
//! key is its table's span tag, eight bytes big-endian, then its primary
//! key as the B-link tree encodes it (`engine/key.rs`), which orders keys
//! as SQL compares their values. So the rows of one table are one run of
//! the keyspace, ordered by their primary keys, and a range of primary
//! keys is one interval of it. A table with no primary key has keys of its
//! tag alone, so it lies whole in one range.
//!
//! ```text
//! key:  span tag u64, big-endian | the primary key's columns, encoded
//! ```

#[cfg(test)]
mod tests;

use std::cmp::Ordering;

use crate::catalog::TableDesc;
use crate::engine::key::{encode_columns, encode_key};
use crate::error::Result;
use crate::storage::Row;
use crate::value::{DataType, Value};

/// \[EXTENSION\] The bytes of a span tag at the head of a key.
pub const TAG_BYTES: usize = 8;

/// \[EXTENSION\] The key of a row of the table of span tag `tag` whose
/// primary key's columns, of `types`, hold `primary`. A table with no
/// primary key gives none, and its rows' key is the tag's alone.
///
/// # Errors
///
/// As `engine::key::encode_key`.
pub fn row_key(tag: u64, primary: &[Value], types: &[DataType]) -> Result<Vec<u8>> {
    let mut key = table_start(tag);
    encode_key(primary, types, &mut key)?;
    Ok(key)
}

/// \[EXTENSION\] What makes the keys of a table's rows, found once a
/// statement: its span tag, and its primary key's columns and their types.
#[derive(Debug, Clone)]
pub struct Keyed {
    /// The table's span tag.
    pub tag: u64,
    columns: Vec<usize>,
    types: Vec<DataType>,
}

impl Keyed {
    /// \[EXTENSION\] What makes the keys of the rows of `desc`, none if it
    /// spans no ranges, its tag 0.
    pub fn of(desc: &TableDesc) -> Option<Keyed> {
        if desc.span == 0 {
            return None;
        }
        let columns = desc.primary_key().map(<[usize]>::to_vec).unwrap_or_default();
        let types = columns.iter().filter_map(|c| desc.columns.get(*c)).map(|c| c.data_type.clone()).collect();
        Some(Keyed { tag: desc.span, columns, types })
    }

    /// \[EXTENSION\] The places of its primary key's columns in a row.
    pub fn columns(&self) -> &[usize] {
        &self.columns
    }

    /// \[EXTENSION\] The key of the row whose primary key holds `primary`.
    ///
    /// # Errors
    ///
    /// As `engine::key::encode_key`.
    pub fn key_of(&self, primary: &[Value]) -> Result<Vec<u8>> {
        row_key(self.tag, primary, &self.types)
    }

    /// \[EXTENSION\] The key of `row`, a row of its table.
    ///
    /// # Errors
    ///
    /// As `engine::key::encode_columns`.
    pub fn key(&self, row: &Row) -> Result<Vec<u8>> {
        let mut key = table_start(self.tag);
        encode_columns(row, &self.columns, &self.types, &mut key)?;
        Ok(key)
    }
}

/// \[EXTENSION\] The least key of the table of span tag `tag`.
pub fn table_start(tag: u64) -> Vec<u8> {
    tag.to_be_bytes().to_vec()
}

/// \[EXTENSION\] The keys of the table of span tag `tag`, from its least up
/// to the least of the next tag, or every key from its least for the
/// greatest tag.
pub fn table(tag: u64) -> Interval {
    let high = tag.checked_add(1).map(table_start);
    Interval { low: table_start(tag), high }
}

/// \[EXTENSION\] The span tag at the head of `key`, none if it is shorter
/// than a tag.
pub fn tag_of(key: &[u8]) -> Option<u64> {
    let head: [u8; TAG_BYTES] = key.get(..TAG_BYTES)?.try_into().ok()?;
    Some(u64::from_be_bytes(head))
}

/// \[EXTENSION\] The keys from `low` up to `high`, `high` itself not among
/// them, or every key from `low` if `high` is none: the bounds of a range,
/// or the keys a read restricts itself to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interval {
    /// The least key.
    pub low: Vec<u8>,
    /// The key past the last, none for no end.
    pub high: Option<Vec<u8>>,
}

impl Interval {
    /// \[EXTENSION\] Every key.
    #[must_use]
    pub fn every() -> Interval {
        Interval { low: Vec::new(), high: None }
    }

    /// \[EXTENSION\] Whether it holds `key`.
    pub fn holds(&self, key: &[u8]) -> bool {
        self.low.as_slice() <= key && self.high.as_deref().is_none_or(|high| key < high)
    }

    /// \[EXTENSION\] Whether it holds no key.
    pub fn is_empty(&self) -> bool {
        self.high.as_deref().is_some_and(|high| high <= self.low.as_slice())
    }

    /// \[EXTENSION\] The keys both it and `other` hold, empty if none.
    #[must_use]
    pub fn meet(&self, other: &Interval) -> Interval {
        let low = self.low.clone().max(other.low.clone());
        let high = match (&self.high, &other.high) {
            (Some(a), Some(b)) => Some(a.clone().min(b.clone())),
            (Some(a), None) => Some(a.clone()),
            (None, Some(b)) => Some(b.clone()),
            (None, None) => None,
        };
        Interval { low, high }
    }

    /// \[EXTENSION\] Whether it holds every key `other` holds.
    pub fn contains(&self, other: &Interval) -> bool {
        other.is_empty()
            || (self.low.as_slice() <= other.low.as_slice()
                && match (self.high.as_deref(), other.high.as_deref()) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some(mine), Some(theirs)) => theirs <= mine,
                })
    }

    /// \[EXTENSION\] Whether it and `other` hold a key both hold.
    pub fn overlaps(&self, other: &Interval) -> bool {
        !self.meet(other).is_empty()
    }

    /// Whether its end comes before `end`, a missing end being past every
    /// key.
    pub(crate) fn ends_before(&self, end: Option<&[u8]>) -> bool {
        match (self.high.as_deref(), end) {
            (Some(mine), Some(theirs)) => mine.cmp(theirs) == Ordering::Less,
            (Some(_), None) => true,
            (None, Some(_) | None) => false,
        }
    }
}
