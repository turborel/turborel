//! \[DESIGN\] The capability of an index whose column Rank weighs by its
//! statistics (RULES.md D87, D1578, D3080). It stands apart from `Index`
//! as only a full-text index offers it, and a hybrid one through its text,
//! so an index hands it out (`Index::ranked`) as it hands out its
//! adjacency or its members.

use std::sync::Arc;

use crate::error::Result;
use crate::fulltext::rank::Statistics;
use crate::fulltext::shipped::Shipped;
use crate::value::Value;

/// \[EXTENSION\] An index Rank of its column weighs by.
pub trait Ranked: Send + Sync {
    /// A snapshot, taken now, of the statistics a rank of its column reads
    /// (RULES.md D87). It may retain the index. A statement takes it once
    /// for all its parts (`Db::ranking_statistics`, RULES.md D3080).
    ///
    /// # Errors
    ///
    /// As reading what it fixes.
    fn ranking_statistics(self: Arc<Self>) -> Result<Option<Arc<dyn Statistics>>>;
    /// \[DESIGN\] (RULES.md D1578, D3080) The statistics a part sent to
    /// another member carries for Rank of `patterns` by its column, those
    /// `statistics`, the statement's, give of the terms they expand to.
    /// None if it cannot send them, which keeps the part home.
    ///
    /// # Errors
    ///
    /// As reading them.
    fn shipped_statistics(self: Arc<Self>, patterns: &[Value], statistics: &dyn Statistics) -> Result<Option<Shipped>>;
}
