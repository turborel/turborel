//! \[EXTENSION\] The rankings of full-text search (RULES.md D87). BM25 is
//! built in, and others are registered (`Database::register_ranking`). An
//! index names one by FULLTEXT.RANKING, and Rank scores by it.
//!
//! The registry is shared, not copied with each change of the database's
//! state. So a full-text index method attached before a ranking is
//! registered sees it at the next CREATE or ALTER INDEX.

use std::sync::{Arc, RwLock, Weak};

use super::Database;
use crate::diagnostics::Extension;
use crate::error::{Code, Result, SqlError};
use crate::fulltext::rank::{Ranking, Rankings, built_in, named};
use crate::lexer::authorization_identifier;
use crate::plugin::retired::Retired;
use crate::sync::{read, read_builtin, write, write_builtin};

/// The rankings registered, beside the built-in one. \[EXTENSION\] It also
/// holds those of extensions, held weakly because the states that hold the
/// extensions hold them, and retired as a drop is published (RULES.md
/// D169, D221).
#[derive(Clone, Default)]
pub(crate) struct SharedRankings(Arc<RwLock<Vec<Arc<dyn Ranking>>>>, Arc<RwLock<Vec<Weak<dyn Ranking>>>>);

impl SharedRankings {
    /// Every ranking, the built-in first, as they are registered when the
    /// closure is called. A full-text index method reads this
    /// (`with_rankings`). The closure cannot report an error, and no
    /// ranking's code runs while these locks are held, so it reads them as
    /// a built-in's own (`read_builtin`).
    pub(crate) fn closure(&self) -> Rankings {
        let (shared, extension) = (Arc::clone(&self.0), Arc::clone(&self.1));
        let builtin = built_in();
        Arc::new(move || {
            let mut all = builtin();
            all.extend(read_builtin(&shared).iter().cloned());
            all.extend(read_builtin(&extension).iter().rev().filter_map(Weak::upgrade));
            all
        })
    }

    /// \[EXTENSION\] Adds `ranking`, an extension's, held weakly.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the lock is poisoned (RULES.md R-ERR-4).
    pub(crate) fn add_extension(&self, ranking: &Arc<dyn Ranking>) -> Result<()> {
        let mut all = write(&self.1)?;
        all.retain(|r| r.strong_count() > 0);
        all.push(Arc::downgrade(ranking));
        Ok(())
    }

    /// \[EXTENSION\] Drops the rankings of extensions whose drop is
    /// published (`plugin/retired.rs`).
    pub(crate) fn retire(&self, retired: &Retired) {
        retired.sweep(&mut write_builtin(&self.1));
    }

    /// Whether a ranking of `name` is built in or registered, not of an
    /// extension.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the lock is poisoned (RULES.md R-ERR-4).
    pub(crate) fn registered(&self, name: &str) -> Result<bool> {
        let builtin = built_in()().into_iter().any(|r| r.name().eq_ignore_ascii_case(name));
        Ok(builtin || read(&self.0)?.iter().any(|r| r.name().eq_ignore_ascii_case(name)))
    }

    /// The ranking named `name`, in any case.
    pub(crate) fn named(&self, name: &str) -> Option<Arc<dyn Ranking>> {
        named(&self.closure(), name)
    }

    /// Adds `ranking`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a ranking of its name is built in or registered, or
    /// if the lock is poisoned (RULES.md R-ERR-4). The name is checked and
    /// the ranking added under one lock, so two of one name cannot both be
    /// added.
    fn add(&self, ranking: Arc<dyn Ranking>) -> Result<()> {
        let mut all = write(&self.0)?;
        let name = ranking.name();
        let taken = |r: &Arc<dyn Ranking>| r.name().eq_ignore_ascii_case(name);
        let extension = read(&self.1)?.iter().filter_map(Weak::upgrade).any(|r| taken(&r));
        if built_in()().iter().any(taken) || all.iter().any(taken) || extension {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] a ranking {name} is registered already")));
        }
        all.push(ranking);
        Ok(())
    }
}

impl Database {
    /// \[EXTENSION\] Registers a ranking of full-text search, which an
    /// index names by its option FULLTEXT.RANKING and Rank then scores its
    /// column's documents by (RULES.md D87). Its contract is `Ranking`'s.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its name is no regular identifier in upper case, or
    /// a ranking of its name is built in or registered already.
    pub fn register_ranking(&self, ranking: Box<dyn Ranking>) -> Result<()> {
        let ranking: Arc<dyn Ranking> = Arc::from(ranking);
        let name = ranking.name().to_owned();
        if authorization_identifier(&name).ok().as_deref() != Some(name.as_str()) {
            let done =
                Err(SqlError::new(Code::Api, format!("[DESIGN] a ranking is named by a regular identifier in upper case, not {name}")));
            return self.registered((Extension::Ranking, &name), done);
        }
        let done = self.snapshot().and_then(|st| st.rankings.add(ranking));
        self.registered((Extension::Ranking, &name), done)
    }
}

#[cfg(test)]
mod tests;
