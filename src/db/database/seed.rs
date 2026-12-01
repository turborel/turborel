//! A database's hashing seed fixed by a test (RULES.md R-TEST-5).

#![cfg(test)]

use super::Database;
use crate::error::Result;

impl Database {
    /// Hashes its groupings' and joins' keys by the seed of `word` from now
    /// on, in place of the one drawn at random as it opened, so a test whose
    /// rows fall in parts and cells by their keys' hashes finds them in the
    /// same ones each run (RULES.md R-TEST-5).
    pub(crate) fn fix_seed(&self, word: u64) -> Result<()> {
        self.change(|st| {
            st.functions.set_seed(crate::exec::Seed::fixed(word));
            Ok(())
        })
    }
}
