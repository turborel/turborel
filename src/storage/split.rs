//! \[DESIGN\] A scan split into morsels (RULES.md D290). Morsels are parts of
//! a table's rows that the executor's workers read apart, all at once, as
//! Leis, Boncz, Kemper and Neumann, "Morsel-Driven Parallelism" (2014), cut
//! a pipeline's input. Together the morsels give
//! every row the scan they split gives, once each, as the transaction
//! that asked for them sees it.

use std::sync::Arc;

use super::{Batches, Conjunct, Rows, VettedBatches, unvetted};

/// \[DESIGN\] A scan of a table split into morsels (`TableStorage::split`).
/// It holds what the scan holds, its reader and the table's parts as they
/// were as it was split, so each morsel reads the rows the whole scan
/// would, whichever thread reads it and whenever.
pub trait Split: Send + Sync {
    /// How many morsels it has.
    fn morsels(&self) -> usize;

    /// The rows of morsel `n`, each with its id, in the order the scan
    /// gives them. A table's come by row id and an index's by key. A morsel
    /// past the last has none. A row the engine cannot read is an error
    /// item, as of `TableStorage::scan`.
    fn morsel(&self, n: usize) -> Rows;

    /// \[DESIGN\] (RULES.md D354, D366) The rows of morsel `n` by batch, as
    /// the scan by batch (`TableStorage::scan_batches`) reads them, of the
    /// columns asked for alone, with those of `late` late if it can. None,
    /// the default, if its engine does not read them so. A morsel's batches
    /// hold the rows `morsel` gives, in its order.
    fn morsel_batches(&self, n: usize, late: &[usize]) -> Option<Batches> {
        let _ = (n, late);
        None
    }

    /// \[DESIGN\] (RULES.md D1267) As `morsel_batches`, the columns of
    /// `asked.0` late and those of `asked.1` measured if it can, late
    /// with their values' octet lengths and never decoded
    /// (`TableStorage::scan_vetted`). The default is `morsel_batches`, with
    /// none measured.
    fn morsel_measured(&self, n: usize, asked: (&[usize], &[usize])) -> Option<Batches> {
        self.morsel_batches(n, asked.0)
    }

    /// \[DESIGN\] (RULES.md D1266) As `morsel_measured`, each batch with
    /// what the scan judged of it (`Vetted`), as
    /// `TableStorage::scan_vetted` gives a scan's. The default says nothing
    /// of any.
    fn morsel_vetted(&self, n: usize, asked: (&[usize], &[usize])) -> Option<VettedBatches> {
        self.morsel_measured(n, asked).map(unvetted)
    }

    /// \[DESIGN\] (RULES.md D1241) The same split, each morsel reading the
    /// same rows, told `more` beside its condition. `more` is a conjunct
    /// true of every row its reader wants, as the bound of a sort of its
    /// first rows is. None, the default, if its engine takes none.
    fn told(&self, more: Conjunct) -> Option<Arc<dyn Split>> {
        let _ = more;
        None
    }
}

/// \[DESIGN\] (RULES.md D1520) What `TableStorage::split_versions` gives by
/// default. An engine splits the versions `TableStorage::versions` gives
/// into morsels of about the rows asked for, for the workers of a parallel
/// fill of an index (`db/fill.rs`). Together the morsels give each version
/// once, each morsel in the order the engine reads it. An engine that
/// cannot split them gives none, this default, and the fill reads
/// `versions` as one part.
#[must_use]
pub(super) fn unsplit_versions() -> Option<Arc<dyn Split>> {
    None
}
