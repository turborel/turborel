//! \[EXTENSION\] What a range of a spanning database keeps of itself: its
//! bounds, logged each time they change and kept by its checkpoints
//! (RULES.md D4190), and the catalog a range made new for a split takes of
//! its source before any key is handed to it (RULES.md D3791). Each is a
//! record of its own, outside any transaction and synced, which recovery
//! and a replica following the log make again (`Change::Ranged`).

use crate::bytes::Reader;
use crate::db::snapshot::Snapshot;
use crate::db::{Database, State};
use crate::error::{Code, Result, SqlError};
use crate::log::record::{Change, Ranged};
use crate::span::Bounds;

impl Database {
    /// \[EXTENSION\] Makes `bounds` those of this database's own range, so
    /// a row whose key they do not hold is written on the range that does
    /// (RULES.md D3612, D3775). They are logged and synced first, so they
    /// outlast a crash (RULES.md D4190). Told none, a database holds every
    /// key it is sent.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. The log's, if the record
    /// cannot be written or synced, the bounds then not changed.
    pub fn set_span_bounds(&self, bounds: Bounds) -> Result<()> {
        self.change(|st| st.set_bounds(bounds))
    }

    /// \[EXTENSION\] The bounds of its own range, if it was told them.
    pub fn span_bounds(&self) -> Option<Bounds> {
        self.snapshot().ok().and_then(|st| st.jobs.ranging().bounds()).map(|b| (*b).clone())
    }

    /// \[EXTENSION\] The catalog of this database, as a range made new for
    /// a split takes it (`adopt_catalog`, RULES.md D3791).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. SQLCODE -900 if a list of
    /// it is past what a stored count holds.
    pub fn catalog_image(&self) -> Result<Vec<u8>> {
        let snapshot = Snapshot::of(&*self.snapshot()?)?;
        snapshot.sized()?;
        let mut out = Vec::new();
        snapshot.put(&mut out);
        snapshot.put_later(&mut out);
        Ok(out)
    }

    /// \[EXTENSION\] Takes `catalog`, another range's (`catalog_image`), as
    /// this database's own: its schemas, tables, indexes, routines, users
    /// and settings, each table empty with a storage of its own (RULES.md
    /// D3791). It is logged and synced first. A database that holds the
    /// same catalog already, by fingerprint, as one that took it before a
    /// crash cut its hand-off short, takes nothing and is done (RULES.md
    /// D4241).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. SQLCODE -900 if it holds a
    /// table and another catalog, as only a range made new takes a
    /// catalog. SQLCODE -916 if `catalog` is malformed. The log's, if the
    /// record cannot be written or synced; an engine's or index method's,
    /// making a storage.
    pub fn adopt_catalog(&self, catalog: &[u8]) -> Result<()> {
        let snapshot = image_of(catalog, &self.types()?)?;
        let taken = snapshot.clone().fingerprint();
        if self.catalog_fingerprint()? == taken {
            return Ok(());
        }
        self.change(|st| {
            if !st.catalog.tables().is_empty() {
                return Err(SqlError::new(
                    Code::Unsupported,
                    "[EXTENSION] RULES.md D3791: a range that holds a table takes no other range's catalog",
                ));
            }
            st.log_definition(None, Change::Ranged(Ranged::Adopted(catalog.to_vec())))?;
            st.install(&snapshot)
        })
    }
}

/// The snapshot `catalog` holds, as `catalog_image` wrote it.
fn image_of(catalog: &[u8], types: &crate::value::types::TypeRegistry) -> Result<Snapshot> {
    let mut r = Reader::new(catalog, "catalog a range took").with_types(types);
    let mut snapshot = Snapshot::get(&mut r)?;
    snapshot.get_later(&mut r)?;
    r.finish()?;
    Ok(snapshot)
}

impl State {
    /// Logs `bounds` and makes them its range's (RULES.md D4190).
    ///
    /// # Errors
    ///
    /// The log's, if the record cannot be written or synced.
    pub(crate) fn set_bounds(&mut self, bounds: Bounds) -> Result<()> {
        self.log_definition(None, Change::Ranged(Ranged::Bounds(bounds.clone())))?;
        self.jobs.ranging().set_bounds(bounds);
        Ok(())
    }

    /// Makes again what `ranged`, read from the log, made (RULES.md D4190,
    /// D3791), without logging it.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if a catalog it holds is malformed; an engine's or
    /// index method's, making a storage.
    pub(crate) fn replay_ranged(&mut self, ranged: &Ranged) -> Result<()> {
        match ranged {
            Ranged::Bounds(bounds) => {
                self.jobs.ranging().set_bounds(bounds.clone());
                Ok(())
            }
            Ranged::Adopted(catalog) => {
                let snapshot = image_of(catalog, &self.types)?;
                self.install(&snapshot)
            }
        }
    }
}
