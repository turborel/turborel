//! \[DESIGN\] A kind of table storage (`StorageEngine`), which makes and
//! opens the `TableStorage` of each table placed in it.

use super::{TableOption, TableStorage};
use crate::catalog::TableDesc;
use crate::error::Result;
use crate::log::Lsn;
use crate::memory::Host;
use crate::settings::Configurable;

/// \[DESIGN\] A kind of table storage. It creates the `TableStorage` of each
/// table placed in it.
///
/// The contract follows (RULES.md R-SAFE-3). `test/integration/contracts.rs`
/// checks it for the built-in engines.
/// * `name` is unique among the registered engines, and constant.
/// * `create_table` returns an empty table for the columns of `desc`, or an
///   error, and in that case makes nothing.
/// * `open_table` returns the table whose `locator` it gave, holding every
///   change up to its `durable_through`, or `None` if it keeps nothing
///   between runs. The database then makes it anew and replays the log.
/// * `checkpoint(at)` is called with no change half made, and captures
///   every change logged before `at`. Once `checkpoint_finish` then
///   succeeds, they are durable in the engine, or prepared to be its once
///   the checkpoint's image is recorded and `checkpoint_commit` is called
///   (RULES.md D4040), and each table's `durable_through` is at least `at`.
///   Changes made between the two are not part of the checkpoint.
/// * `attach` is called once, as the engine is registered, before any other
///   method but `name`. It reserves the memory its caches hold from the
///   `Host`'s budget, and gives it back as they are dropped (RULES.md D38).
/// * `settings` names each setting under the engine's name (RULES.md D36);
///   `configure` is called with no lock of the database held. It takes
///   effect for what the engine does after it returns.
/// * Methods may be called from several threads at once (`Send + Sync`). An
///   implementation guards its own state.
/// * No method may call back into the `Database` or its sessions (RULES.md
///   R-ERR-4). The `Database` docs say what happens if one does.
pub trait StorageEngine: Send + Sync {
    /// The name the engine is chosen by.
    fn name(&self) -> &'static str;
    /// \[EXTENSION\] The options its tables take (RULES.md D41), each with
    /// its kind and default, set by `CREATE TABLE ... WITH (...)` and changed
    /// by ALTER TABLE. `create_table` and `open_table` find a table's in
    /// its descriptor (`TableDesc::options`). The default is none.
    fn table_options(&self) -> Vec<TableOption> {
        Vec::new()
    }
    /// \[EXTENSION\] Whether it passes its tables' rows through their
    /// ENCODINGS as it stores them (RULES.md D48), each with its encodings
    /// named (`Pipeline::seal`). A table of an engine that does not may name
    /// none. The default is false.
    fn seals(&self) -> bool {
        false
    }
    /// Takes the memory budget the database registering it provides.
    /// The default does nothing, for an engine that holds no cache.
    ///
    /// # Errors
    ///
    /// The engine cannot work with it; it is not registered.
    fn attach(&self, _host: &Host) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] Takes the kernels the database runs on (RULES.md D354,
    /// D570). Its tables opened after decode and judge their vectors on
    /// them. It is told as it is registered, and again as kernels are.
    /// The default does nothing, for an engine that runs no kernel.
    fn use_kernels(&self, _kernels: std::sync::Arc<dyn crate::kernels::Kernels>) {}
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. The default is none.
    fn configurable(&self) -> Option<&dyn Configurable> {
        None
    }
    /// The storage for a new, empty table described by `desc`.
    ///
    /// # Errors
    ///
    /// The engine cannot make the table (for an engine on disk, its file).
    /// The definition fails.
    fn create_table(&self, desc: &TableDesc) -> Result<Box<dyn TableStorage>>;
    /// The storage of the table described by `desc` that this engine made
    /// before, found by the `locator` it gave (`TableStorage::locator`), or
    /// `None` if it keeps nothing between runs. The default is `None`.
    ///
    /// # Errors
    ///
    /// The engine cannot read the table. The database is not opened.
    fn open_table(&self, _desc: &TableDesc, _locator: &[u8]) -> Result<Option<Box<dyn TableStorage>>> {
        Ok(None)
    }
    /// \[DESIGN\] (RULES.md D4040) Whether its capture seals a batch that
    /// only the checkpoint's image commits. Such an engine captures after
    /// every other and after the plug-ins' directories are sealed, so a
    /// capture failing before it leaves no batch of its sealed. The default
    /// is false.
    fn captures_last(&self) -> bool {
        false
    }
    /// Captures every change logged before position `at`, for
    /// `checkpoint_finish` to make durable (RULES.md D25,
    /// `db/checkpoint.rs`). It is called with writers held, so it should be
    /// quick. The default does nothing, for an engine that keeps nothing.
    ///
    /// # Errors
    ///
    /// The engine cannot write its files. The checkpoint fails, and the
    /// last one stands.
    fn checkpoint(&self, _at: Lsn) -> Result<()> {
        Ok(())
    }
    /// Makes what the last `checkpoint` captured durable, while writers go
    /// on. What it wrote to its directory declared shadowed
    /// (`PluginFiles::declare`, RULES.md D56) is prepared already, to be
    /// the directory's once the checkpoint's image is recorded (RULES.md
    /// D4040). An engine whose files are shadowed prepares their batch so
    /// here, and commits it in `checkpoint_commit`. The default does
    /// nothing.
    ///
    /// # Errors
    ///
    /// The engine cannot write or sync its files. The checkpoint fails, and
    /// the last one stands.
    fn checkpoint_finish(&self) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] (RULES.md D4040) Commits what `checkpoint_finish`
    /// prepared, once the checkpoint's image is recorded. The default does
    /// nothing.
    ///
    /// # Errors
    ///
    /// The engine cannot write or sync its files. The image stands, and
    /// what was prepared is committed as the database opens again.
    fn checkpoint_commit(&self) -> Result<()> {
        Ok(())
    }
}
