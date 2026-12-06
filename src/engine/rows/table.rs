//! \[DESIGN\] A row-store table made, or opened from its meta page
//! (RULES.md D31).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::counted::Counted;
use super::ids::IdBlocks;
use super::lobs::LobSpace;
use super::meta::{Meta, meta_content, parse_meta};
use super::mvcc::Versions;
use super::sealing::Sealing;
use super::stats::{Gathered, Kept};
use super::zones::{Place, Zones, keeps_any};
use super::{Frozen, KEY, RESERVE, RowTable, TableFiles, TableOptions, VERSION, corrupt};
use crate::disk::pager::PageId;
use crate::engine::record::{RecordFormat, Spill};
use crate::engine::tree::BLinkTree;
use crate::error::{Code, Result, SqlError};
use crate::value::DataType;

/// What a table's meta page names, made or read.
pub(super) struct Found {
    meta: PageId,
    tree: BLinkTree,
    /// The row ids reserved.
    reserved: u64,
    /// The page listing its zone maps' pages, 0 for none.
    zones: u64,
    /// Its count of rows as its meta page holds it.
    rows: u64,
    /// Its large objects' tree's meta page, 0 for none.
    lobs: u64,
}

/// The table's statistics, none yet, kept as `options` say and saved
/// with its pages (`rows/stats/saved.rs`).
fn gathered(files: &TableFiles, (meta, counted): (PageId, &Arc<Counted>), types: &[DataType], options: &TableOptions) -> Result<Gathered> {
    let kept = Arc::new(Kept::new(files, meta, counted, &RecordFormat::new(types)));
    files.note_statistics(&kept)?;
    Ok(Gathered::new(options.statistics).kept_by(kept))
}

impl RowTable {
    /// Creates an empty table of columns of `types` in `files`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the file is not a registered pager file, and the
    /// buffer pool's errors.
    pub fn create(files: &TableFiles, types: &[DataType], options: TableOptions) -> Result<RowTable> {
        let tree = BLinkTree::create(Arc::clone(&files.pool), files.file)?;
        // Its zone maps' directory, if it keeps any, listing no page yet.
        let zones = if options.columns.is_none() && keeps_any(types) { files.pool.new_page(files.file)?.0.0 } else { 0 };
        let meta = {
            let (meta, mut page) = files.pool.new_page(files.file)?;
            *page = meta_content(Meta { tree: tree.meta(), reserved: RESERVE, directory: 0, zones, rows: 0, lobs: 0, statistics: 0 });
            meta
        };
        RowTable::with(files, Found { meta, tree, reserved: RESERVE, zones, rows: 0, lobs: 0 }, types, options)
    }

    /// Opens the table whose meta page is `meta`, of columns of `types`.
    /// Row ids go on past those it reserved. Its count of rows and its zone
    /// maps are read as its last checkpoint saved them (`rows/counted.rs`,
    /// `rows/zones/saved.rs`). If its file is not shadowed, its rows are
    /// counted by their newest versions instead. Its statistics
    /// are those a checkpoint saved (`rows/stats/saved.rs`). If none were
    /// saved, they are gathered when first asked for (`rows/recovery.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `meta` is not a table's meta page, or a row cannot
    /// be read. Otherwise as `create`.
    pub fn open(files: &TableFiles, meta: PageId, types: &[DataType], options: TableOptions) -> Result<RowTable> {
        RowTable::open_with(files, (meta, types), options, Sealing::plain())
    }

    /// As `open`, its rows sealed as `sealing` says, its frozen row groups'
    /// pages too. Their directory is read on first use (`frozen/unread.rs`).
    pub(super) fn open_with(
        files: &TableFiles,
        (meta, types): (PageId, &[DataType]),
        options: TableOptions,
        sealing: Sealing,
    ) -> Result<RowTable> {
        let named = {
            let page = files.pool.read(files.file, meta.0)?;
            parse_meta(&page).ok_or_else(|| corrupt(&format!("page {} is not a table's meta page of this format", meta.0)))?
        };
        let tree = BLinkTree::open(Arc::clone(&files.pool), files.file, named.tree)?;
        let (reserved, zones, rows, lobs) = (named.reserved, named.zones, named.rows, named.lobs);
        let table = RowTable::with(files, Found { meta, tree, reserved, zones, rows, lobs }, types, options)?.sealed(sealing)?;
        table.load_directory(named.directory);
        table.zones.load(reserved)?;
        let live = if files.counts_kept() {
            usize::try_from(rows).unwrap_or(usize::MAX)
        } else {
            files.passed();
            table.count_newest()?
        };
        table.counted.live.store(live, Ordering::Release);
        table.gathered.restore(named.statistics, u64::try_from(live).unwrap_or(u64::MAX));
        table.gathered.gather_when_asked();
        Ok(table)
    }

    fn with(files: &TableFiles, found: Found, types: &[DataType], options: TableOptions) -> Result<RowTable> {
        let Found { meta, tree, reserved, zones: directory, rows, lobs } = found;
        // Keyed by row id: its rows' leaves are noted for their index
        // entries' hints (RULES.md D500).
        tree.note_rows();
        let counted = Arc::new(Counted::new((&files.pool, files.file), meta, rows));
        files.note_counted(&counted)?;
        let sealing = Arc::new(Sealing::plain());
        let place = (directory != 0).then(|| Place {
            pool: Arc::clone(&files.pool),
            file: files.file,
            sealing: Arc::clone(&sealing),
            directory: PageId(directory),
            segments: Vec::new(),
            unread: Vec::new(),
        });
        // A column store table's zones are of its tree's rows alone, so a
        // scan skips the tree's blocks as it does frozen chunks. They are kept
        // in memory only, as its rows are soon frozen (`rows/frozen/batches.rs`).
        let next = Arc::new(AtomicU64::new(reserved));
        let zones = Arc::new(Zones::new(types, true, place).over(Arc::clone(&next)).telling(Arc::clone(&files.work)));
        // A table of the column store reads by zone from the first. Any
        // other keeps none until one is asked for (`zones/cold.rs`).
        if options.columns.is_some() {
            zones.begin_warm();
        }
        if zones.directory() != 0 {
            files.note_zones(&zones)?;
        }
        let threshold = options.out_of_line.unwrap_or(files.pool.capacity(files.file)?.checked_div(4).unwrap_or_default());
        // A row's record shares its leaf entry with its key and its version.
        let spill = Spill { threshold, most: tree.max_entry().saturating_sub(KEY).saturating_sub(VERSION) };
        let lobs = Arc::new(LobSpace::open((&files.pool, files.file), types, lobs, Arc::clone(&sealing))?);
        Ok(RowTable {
            lobs,
            pool: Arc::clone(&files.pool),
            file: files.file,
            undo: Arc::clone(&files.undo),
            versions: Versions::bounded(options.bounds(), Arc::clone(&files.work), Arc::clone(&files.statuses)),
            meta,
            tree,
            format: RecordFormat::new(types),
            spill,
            next,
            blocks: IdBlocks::new(),
            reserved: AtomicU64::new(reserved),
            reserving: Mutex::new(()),
            gathered: gathered(files, (meta, &counted), types, &options)?,
            counted,
            durable: Arc::clone(&files.durable),
            discarded: AtomicBool::new(false),
            sealing,
            kernels: files.kernels(),
            frozen: Frozen::new(options.columns).placed((files.segments.as_ref(), &files.work), meta.0),
            freezes: Arc::clone(&files.freezes),
            zones,
            headers: Arc::clone(&files.headers),
            conditions: Arc::clone(&files.conditions),
            system_cache: Arc::clone(&files.system_cache),
        })
    }

    /// The table, its rows sealed as `sealing` says, its large objects too.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its large objects' space is already shared, as it
    /// would then keep objects not sealed.
    pub(super) fn sealed(mut self, sealing: Sealing) -> Result<RowTable> {
        self.sealing = Arc::new(sealing);
        self.zones.seal_with(&self.sealing);
        self.gathered.seal_with(&self.sealing);
        // No value reads its objects before the table is sealed, so the
        // space is the table's alone.
        let lobs = Arc::get_mut(&mut self.lobs)
            .ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a table's large objects are read before the table is sealed"))?;
        lobs.seal_with(Arc::clone(&self.sealing));
        Ok(self)
    }

    /// Its meta page, by which `open` finds it.
    pub fn meta(&self) -> PageId {
        self.meta
    }
}
