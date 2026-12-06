//! The row store's own methods. It is made over files or in memory, given
//! the database's budget and work areas, and told its settings.

use crate::engine::columns::cache::{self, HeaderCache};
use crate::engine::columns::conditions::{self, ConditionCache};
use crate::hash::xxhash::Xxh3Map;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use super::options::encodings_of;
use super::{COLUMN_STORE, ROW_STORE, Sealing, TableFiles, TableOptions};
use crate::catalog::{QualifiedName, TableDesc};
use crate::disk::encoding::Encodings;
use crate::engine::{MEMORY_POOL_BYTES, MemoryPages};
use crate::error::Result;
use crate::log::MemoryLog;
use crate::memory::MemoryBudget;
use crate::settings::Configurable;
use crate::spill::WorkAreas;
use crate::sync::lock_builtin;

/// `defaults`, its tables freezing their rows as it says, or as the
/// column store's defaults do.
fn freezing(defaults: TableOptions) -> TableOptions {
    TableOptions { columns: Some(defaults.columns.unwrap_or_default()), ..defaults }
}

/// \[DESIGN\] The row store: tables as B-link trees of row versions, in
/// one pager file of a buffer pool, older versions in an undo store.
pub struct RowStore {
    /// Where its tables are. For a store in memory they are made when the
    /// first table is.
    pub(super) files: Mutex<Option<TableFiles>>,
    /// Its pages in memory, for files made in memory. They draw on a budget
    /// of their own until the store is attached to a database (`attach`).
    pub(super) memory: Arc<MemoryPages>,
    pub(super) defaults: TableOptions,
    /// Options for tables not yet created, by name.
    pub(super) tables: Mutex<Xxh3Map<QualifiedName, TableOptions>>,
    /// The database's work areas, once attached, shared with its tables.
    pub(super) work: Arc<RwLock<Option<Arc<WorkAreas>>>>,
    /// The kernels its tables decode and judge on, once told (RULES.md
    /// D570). They are its files', shared.
    pub(super) kernels: super::files::Kernels,
    /// The database's encodings, once attached. The option ENCODINGS of
    /// its tables names encodings among these.
    pub(super) encodings: Mutex<Arc<Encodings>>,
    /// Its name, `ROW_STORE`, or `COLUMN_STORE`, whose tables freeze their
    /// rows.
    pub(super) name: &'static str,
    /// Whether it checkpoints its files. The column store sharing the row
    /// store's does not, as the row store checkpoints them for both.
    pub(super) checkpoints: bool,
    /// The headers of its tables' frozen row groups held in memory, of
    /// the database's budget once attached (`columns/cache.rs`).
    pub(super) headers: Arc<HeaderCache>,
    /// What its tables' scans found their conditions keep of each frozen
    /// group, of the database's budget once attached
    /// (`columns/conditions.rs`, RULES.md D3859).
    pub(super) conditions: Arc<ConditionCache>,
    /// STORAGE.SYSTEM_CACHE_BYTES, as its tables over files on a disk
    /// price their fetches by it. None for a store in memory, whose files
    /// are all held.
    pub(super) system_cache: Option<Arc<AtomicU64>>,
}

impl RowStore {
    /// A row store keeping its tables in `files`, each with `defaults`
    /// unless `configure` says otherwise.
    pub fn new(files: TableFiles, defaults: TableOptions) -> RowStore {
        let work = Arc::clone(&files.work);
        let kernels = Arc::clone(&files.kernels);
        let headers: Arc<HeaderCache> = Arc::default();
        let conditions: Arc<ConditionCache> = Arc::default();
        let system_cache = Some(Arc::clone(&files.system_cache));
        RowStore {
            files: Mutex::new(Some(TableFiles { headers: Arc::clone(&headers), conditions: Arc::clone(&conditions), ..files })),
            headers,
            conditions,
            memory: MemoryPages::new(0),
            defaults,
            tables: Mutex::new(Xxh3Map::default()),
            work,
            kernels,
            encodings: Mutex::default(),
            name: ROW_STORE,
            checkpoints: true,
            system_cache,
        }
    }

    /// \[DESIGN\] The column store over the row store's `files` (RULES.md
    /// D31). Its tables freeze their rows into groups of their columns'
    /// values, each with `defaults` unless `configure` says otherwise. Their
    /// files are the row store's, which checkpoints them.
    pub fn columns(files: TableFiles, defaults: TableOptions) -> RowStore {
        RowStore { name: COLUMN_STORE, checkpoints: false, defaults: freezing(defaults), ..RowStore::new(files, defaults) }
    }

    /// \[DESIGN\] A row store keeping its tables in memory, in a file system
    /// of its own (`MemoryFileSystem`), older versions in a `MemoryLog`.
    /// It is the built-in engine of a database kept nowhere else. Its files
    /// are made when its first table is, so making it cannot fail. Its
    /// buffer pool (`MEMORY_POOL_BYTES`) is reserved then, of the budget of
    /// the database it is attached to, or of its own.
    pub fn in_memory(defaults: TableOptions) -> RowStore {
        RowStore::sharing(defaults, MemoryPages::new(MEMORY_POOL_BYTES))
    }

    /// As `in_memory`, its tables in `memory`, which others may share.
    pub(crate) fn sharing(defaults: TableOptions, memory: Arc<MemoryPages>) -> RowStore {
        RowStore {
            files: Mutex::new(None),
            headers: Arc::default(),
            conditions: Arc::default(),
            memory,
            defaults,
            tables: Mutex::new(Xxh3Map::default()),
            work: Arc::default(),
            kernels: Arc::default(),
            encodings: Mutex::default(),
            name: ROW_STORE,
            checkpoints: true,
            system_cache: None,
        }
    }

    /// As `columns`, its tables in `memory`, which others may share.
    pub(crate) fn columns_sharing(defaults: TableOptions, memory: Arc<MemoryPages>) -> RowStore {
        RowStore { name: COLUMN_STORE, defaults: freezing(defaults), ..RowStore::sharing(defaults, memory) }
    }

    /// As it is, its tables' conditions' cache `conditions`, the
    /// database's, which outlives it (RULES.md D3859).
    pub(crate) fn with_conditions(self, conditions: &Arc<ConditionCache>) -> RowStore {
        if let Some(files) = lock_builtin(&self.files).as_mut() {
            files.conditions = Arc::clone(conditions);
        }
        RowStore { conditions: Arc::clone(conditions), ..self }
    }

    /// Makes `encodings` those its tables' option ENCODINGS names.
    pub(crate) fn use_encodings(&self, encodings: Arc<Encodings>) {
        *lock_builtin(&self.encodings) = encodings;
    }

    /// How the rows of the table `desc` describes are sealed.
    pub(super) fn sealing(&self, desc: &TableDesc) -> Sealing {
        Sealing::named(Arc::clone(&lock_builtin(&self.encodings)), &encodings_of(desc))
    }

    /// Makes `budget` the one its pool in memory draws on, if made after.
    pub(crate) fn use_budget(&self, budget: Arc<MemoryBudget>) {
        self.headers.use_budget(Arc::clone(&budget));
        self.conditions.use_budget(Arc::clone(&budget));
        self.memory.use_budget(budget);
    }

    /// Makes `work` the work areas its transactions' changes spill to.
    pub(crate) fn use_work(&self, work: Arc<WorkAreas>) {
        *self.work.write().unwrap_or_else(PoisonError::into_inner) = Some(work);
    }

    /// Its files, made in memory if it has none yet.
    pub(super) fn files(&self) -> Result<TableFiles> {
        let mut files = lock_builtin(&self.files);
        if let Some(files) = files.as_ref() {
            return Ok(files.clone());
        }
        let (pool, file) = self.memory.file("the pool in memory of the built-in engine and index methods")?;
        let made = TableFiles {
            work: Arc::clone(&self.work),
            kernels: Arc::clone(&self.kernels),
            headers: Arc::clone(&self.headers),
            conditions: Arc::clone(&self.conditions),
            ..TableFiles::new(pool, file, Arc::new(MemoryLog::new()))
        };
        *files = Some(made.clone());
        Ok(made)
    }

    /// Has its pool read `pages` ahead at once. That is its files' pool,
    /// and its pages' in memory, made or when they are.
    pub(super) fn set_read_ahead(&self, pages: usize) {
        if let Some(files) = lock_builtin(&self.files).as_ref() {
            files.pool.set_read_ahead(pages);
        }
        self.memory.set_read_ahead(pages);
    }

    /// Sets the options of `table`, for when it is created.
    pub fn configure(&self, table: QualifiedName, options: TableOptions) {
        lock_builtin(&self.tables).insert(table, options);
    }
}

impl Configurable for RowStore {
    /// The column store's, whose tables freeze rows into groups. It is the
    /// bytes of their headers it holds (`columns/cache.rs`). The executor's
    /// settings of the conditions' cache are the database's own.
    fn settings(&self) -> Vec<crate::settings::Definition> {
        (self.name == COLUMN_STORE).then(|| cache::declared(self.name)).into_iter().collect()
    }
    /// The headers it holds, the conditions' cache of its frozen groups
    /// (EXECUTOR.CONDITION_CACHE, RULES.md D3859), and the pages its pool reads ahead, of its
    /// data file's or in memory (STORAGE.READ_AHEAD_PAGES). Index methods on
    /// the same pool share the read-ahead. Over files on a disk it also sets
    /// the bytes of them the system's cache holds (STORAGE.SYSTEM_CACHE_BYTES).
    fn configure(&self, settings: &crate::settings::Settings) {
        if let Some(key) = settings.key(&cache::setting_name(self.name)) {
            let budget = crate::settings::budget_bytes(settings.get(crate::settings::MEMORY_BUDGET_BYTES));
            self.headers.set_most(cache::bound(settings.integer(key), budget));
        }
        if self.name == COLUMN_STORE {
            let budget = crate::settings::budget_bytes(settings.get(crate::settings::MEMORY_BUDGET_BYTES));
            let most = conditions::bound(settings.integer(crate::settings::EXECUTOR_CONDITION_CACHE_BYTES), budget);
            self.conditions.configure(settings.is_on(crate::settings::EXECUTOR_CONDITION_CACHE), most);
        } else {
            self.conditions.configure(false, 0);
        }
        self.set_read_ahead(settings.count(crate::settings::READ_AHEAD_PAGES));
        if let Some(cache) = &self.system_cache {
            cache.store(u64::try_from(settings.count(crate::settings::SYSTEM_CACHE_BYTES)).unwrap_or(u64::MAX), Ordering::Release);
        }
    }
}
