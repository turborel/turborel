//! \[EXTENSION\] Hand-offs of a spanning database's keys, asked by the
//! ranges client (RULES.md D3792, D3793). Each call runs the statement
//! ALTER RANGE of its kind on one of the client's connections, outside a
//! transaction, and the node sends it on to the writer of the range giving
//! keys, which hands them off. A key named is that of KV's row of the key.
//! The client keeps no bounds and moves no row itself.

use super::sql::{quoted, run};
use super::{Ranges, Result};

impl Ranges {
    /// \[EXTENSION\] Gives range `range`, never given bounds, every key, so
    /// later splits divide them (RULES.md D3612, D3793).
    ///
    /// # Errors
    ///
    /// As the node fails the statement: SQLCODE -900 if the database spans
    /// no ranges or the range was given other bounds.
    pub fn bound(&self, range: u64) -> Result<()> {
        self.alter(&format!("ALTER RANGE {range} BOUND"))
    }

    /// \[EXTENSION\] Gives the keys of range `source` from `at` up to its
    /// end to range `target`, made new (RULES.md D3614, D3793).
    ///
    /// # Errors
    ///
    /// As the node fails the statement: SQLCODE -900 if `at` is no key of
    /// `source` past its least or `target` holds keys; a conflict if a
    /// range's bounds lock stayed held past its wait, to be run again.
    pub fn split(&self, source: u64, at: &str, target: u64) -> Result<()> {
        self.alter(&format!("ALTER RANGE {source} SPLIT AT {} INTO RANGE {target}", self.key(at)))
    }

    /// \[EXTENSION\] Gives every key of range `source` to range `target`,
    /// the range next to it or one made new, and forwards `source` to it
    /// (RULES.md D3615, D3793).
    ///
    /// # Errors
    ///
    /// As `split`.
    pub fn merge(&self, source: u64, target: u64) -> Result<()> {
        self.alter(&format!("ALTER RANGE {source} MERGE INTO RANGE {target}"))
    }

    /// \[EXTENSION\] Moves the boundary of range `range` nearer `to` to it
    /// (RULES.md D3790, D3793).
    ///
    /// # Errors
    ///
    /// As `split`.
    pub fn move_boundary(&self, range: u64, to: &str) -> Result<()> {
        self.alter(&format!("ALTER RANGE {range} MOVE BOUNDARY TO {}", self.key(to)))
    }

    /// The `<range key>` of KV's row of `key`.
    fn key(&self, key: &str) -> String {
        format!("{}.KV ({})", self.schema, quoted(key))
    }

    /// Runs `sql` on a connection with no transaction open, kept for the
    /// next unless it failed.
    fn alter(&self, sql: &str) -> Result<()> {
        let mut c = self.take()?;
        run(&mut c, sql)?;
        self.keep(c);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3792, D3793. A key a hand-off names
    /// is that of the row of KV in the client's schema, its quotes doubled.
    #[test]
    fn a_key_named_is_a_row_of_kv() {
        let refused = || crate::Failure {
            sqlcode: -919,
            sqlstate: "08001".into(),
            message: "no connection is made".into(),
            rule: None,
            position: None,
            active: false,
            diagnostics: None,
        };
        let ranges = Ranges::new(Arc::new(move || Err(refused())), "S");
        assert_eq!(ranges.key("o'k"), "S.KV ('o''k')");
    }
}
