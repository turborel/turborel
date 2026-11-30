//! \[EXTENSION\] The row store's table options (RULES.md D41). One says how
//! long a value of varying width may be before it goes out of line, and a
//! change of it needs a rebuild. The others change in place. They say how
//! its statistics are sampled and refreshed, what it keeps of its
//! transactions in memory, and, of the column store, how its rows are
//! frozen. A table's options are those its descriptor sets
//! (`TableDesc::options`), else those `RowStore::configure` gave it, else
//! the store's defaults.

use crate::catalog::TableDesc;
use crate::settings::{Kind, column_names};
use crate::stats::Sampling;
use crate::storage::{Rebuild, TableOption};
use crate::value::{Decimal, Value};

/// \[DESIGN\] The default share of a table's rows changed after which its
/// statistics are gathered again, a tenth.
pub const DEFAULT_REFRESH_FRACTION: f64 = 0.1;
/// \[DESIGN\] The default changes past that share, so a small table's are
/// not gathered on every change.
pub const DEFAULT_REFRESH_ROWS: u64 = 50;

/// \[DESIGN\] The default of TRANSACTIONS.TRACKED_ROWS, the rows of a
/// transaction's reads, or writes, of a table tracked one by one. It is
/// about a megabyte of them.
pub const DEFAULT_TRACKED_ROWS: usize = 65_536;

/// \[DESIGN\] The default of TRANSACTIONS.HELD_BYTES, the bytes of a
/// transaction's changes to a table held in memory. It is a megabyte.
pub const DEFAULT_HELD_BYTES: usize = 1 << 20;

/// The names of the row store's table options.
const OUT_OF_LINE: &str = "OUT_OF_LINE";
const SAMPLE: &str = "STATISTICS.SAMPLE";
const BUCKETS: &str = "STATISTICS.BUCKETS";
const REFRESH_FRACTION: &str = "STATISTICS.REFRESH_FRACTION";
const REFRESH_ROWS: &str = "STATISTICS.REFRESH_ROWS";
const TRACKED_ROWS: &str = "TRANSACTIONS.TRACKED_ROWS";
const HELD_BYTES: &str = "TRANSACTIONS.HELD_BYTES";
const GROUP_ROWS: &str = "COLUMNSTORE.GROUP_ROWS";
const FREEZE_ROWS: &str = "COLUMNSTORE.FREEZE_ROWS";
const FREEZE_DELAY: &str = "COLUMNSTORE.FREEZE_DELAY";
const REWRITE_FRACTION: &str = "COLUMNSTORE.REWRITE_FRACTION";
const COMPRESSION: &str = "COLUMNSTORE.COMPRESSION";
const ORDER: &str = "COLUMNSTORE.ORDER";
const BLOOM: &str = "COLUMNSTORE.BLOOM";
const LAYOUT: &str = "COLUMNSTORE.LAYOUT";
const IMPRINTS: &str = "COLUMNSTORE.IMPRINTS";
const SKETCH: &str = "COLUMNSTORE.SKETCH";
const LOAD: &str = "COLUMNSTORE.LOAD";
/// COLUMNSTORE.LOAD's choice of GROUPS for a table that qualifies, else TREE.
const LOAD_DEFAULT: &str = "DEFAULT";
/// COLUMNSTORE.LOAD's choice of loads through the tree.
const LOAD_TREE: &str = "TREE";
/// COLUMNSTORE.LOAD's choice of loads straight to frozen groups.
const LOAD_GROUPS: &str = "GROUPS";
/// What COLUMNSTORE.LOAD takes.
const LOADS: &[&str] = &[LOAD_DEFAULT, LOAD_TREE, LOAD_GROUPS];
/// COLUMNSTORE.COMPRESSION's choice of each chunk's smallest encoding.
const AUTO: &str = "AUTO";
/// COLUMNSTORE.COMPRESSION's choice of values as they are.
const NONE: &str = "NONE";
/// What COLUMNSTORE.COMPRESSION takes.
const COMPRESSIONS: &[&str] = &[AUTO, NONE];
/// COLUMNSTORE.LAYOUT's choice of pages of one column each.
const COLUMNS: &str = "COLUMNS";
/// COLUMNSTORE.LAYOUT's choice of pages of a range of rows each.
const PAX: &str = "PAX";
/// What COLUMNSTORE.LAYOUT takes.
const LAYOUTS: &[&str] = &[COLUMNS, PAX];
/// COLUMNSTORE.IMPRINTS's choice of keeping them.
const ON: &str = "ON";
/// COLUMNSTORE.IMPRINTS's choice of keeping none.
const OFF: &str = "OFF";
/// What COLUMNSTORE.IMPRINTS takes.
const SWITCH: &[&str] = &[ON, OFF];
/// \[DESIGN\] The default of COLUMNSTORE.REWRITE_FRACTION. A fifth of a
/// group's rows are changed, deleted or added to before it is written again.
pub const DEFAULT_REWRITE_FRACTION: f64 = 0.2;

/// \[DESIGN\] The default of COLUMNSTORE.GROUP_ROWS, the rows of a frozen row
/// group. It is 2^16, 32 vectors of 2048 (RULES.md D31).
pub const DEFAULT_GROUP_ROWS: u32 = 1 << 16;
/// \[DESIGN\] The fewest rows of a frozen row group, one vector.
pub const MIN_GROUP_ROWS: u32 = 2048;
/// \[DESIGN\] The most columns COLUMNSTORE.ORDER names. The first one or
/// two order a group's rows into runs a condition skips, and the rest only
/// break their ties. COLUMNSTORE.BLOOM and COLUMNSTORE.SKETCH name as
/// many at most.
pub const MOST_ORDER: usize = 8;
/// \[DESIGN\] The longest COLUMNSTORE.FREEZE_DELAY, in seconds, a leap year.
const MAX_FREEZE_DELAY: u32 = 366 * 24 * 60 * 60;

/// \[DESIGN\] How a table of the row store keeps its rows (RULES.md D31), and
/// its statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TableOptions {
    /// Values of varying width longer than this, in bytes, go out of line; none
    /// for a quarter of a page's capacity.
    pub out_of_line: Option<usize>,
    /// How its statistics are sampled and refreshed.
    pub statistics: Refresh,
    /// The rows of a transaction's reads, or writes, tracked one by one;
    /// none for `DEFAULT_TRACKED_ROWS`.
    pub tracked_rows: Option<usize>,
    /// The bytes of a transaction's changes held in memory; none for
    /// `DEFAULT_HELD_BYTES`.
    pub held_bytes: Option<usize>,
    /// How its rows are frozen into column groups, if it is the column
    /// store's; none if the row store's.
    pub columns: Option<Columns>,
}

/// \[DESIGN\] How a table of the column store freezes its rows into
/// column groups (RULES.md D31).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Columns {
    /// The rows of each group.
    pub group_rows: u32,
    /// The rows committed past the last group after which a freeze is
    /// due; 0 for `group_rows`.
    pub freeze_rows: u64,
    /// The seconds a row stays as it was written after its commit before
    /// it may be frozen.
    pub freeze_delay: u32,
    /// The share of a group's rows the tree has entries for, changed,
    /// deleted or added, past which the group is written again with them;
    /// 0 for never.
    pub rewrite_fraction: f64,
    /// Whether its chunks are compressed, each in the encoding that takes
    /// fewest bytes (`engine/columns/encoded.rs`).
    pub compress: bool,
    /// The columns each group's rows are sorted by as they are frozen.
    pub order: Places,
    /// The columns each group keeps Bloom filters of, in the order of
    /// their places.
    pub bloom: Places,
    /// Whether groups are written in the hybrid layout, a page a range of
    /// rows holding a chunk of each column (`engine/columns/group/pax.rs`).
    pub pax: bool,
    /// Whether groups are written with imprints of the columns that take
    /// them (`engine/columns/imprints.rs`).
    pub imprints: bool,
    /// The columns each group keeps sketches of, if they take them
    /// (`engine/columns/sketch.rs`), in the order of their places.
    pub sketch: Places,
    /// Where a load writes its rows (RULES.md D533).
    pub load: LoadTo,
}

/// \[DESIGN\] Where a load into a table of the column store writes its
/// rows (RULES.md D533).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoadTo {
    /// Straight as frozen groups if the table qualifies for extents (no
    /// index, constraint but NOT NULL, or large object), else through its
    /// tree (RULES.md D1147).
    #[default]
    Default,
    /// Through its tree, frozen into groups in the background.
    Tree,
    /// Each batch straight as a frozen group.
    Groups,
}

/// \[DESIGN\] Columns of a table by their places in the row, at most
/// `MOST_ORDER`. They are those a group's rows are sorted by, ascending,
/// with none meaning row id order. Or they are those it keeps Bloom filters
/// or sketches of.
///
/// Each is held in 16 bits, so a table's options stay small enough to be
/// copied. A place past them is left out, as no table has so many columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Places {
    places: [u16; MOST_ORDER],
    len: u8,
}

impl Places {
    /// Of the columns at `places`, the first `MOST_ORDER` that 16 bits hold.
    pub fn of(places: &[usize]) -> Places {
        let mut order = Places::default();
        let held = places.iter().filter_map(|&p| u16::try_from(p).ok());
        for (slot, place) in order.places.iter_mut().zip(held) {
            *slot = place;
            order.len = order.len.saturating_add(1);
        }
        order
    }

    /// The places of its columns, in order.
    pub fn places(&self) -> Vec<usize> {
        self.places.get(..usize::from(self.len)).unwrap_or_default().iter().copied().map(usize::from).collect()
    }
}

impl Default for Columns {
    fn default() -> Self {
        Columns {
            group_rows: DEFAULT_GROUP_ROWS,
            freeze_rows: 0,
            freeze_delay: 0,
            rewrite_fraction: DEFAULT_REWRITE_FRACTION,
            compress: true,
            order: Places::default(),
            bloom: Places::default(),
            pax: false,
            imprints: false,
            sketch: Places::default(),
            load: LoadTo::Default,
        }
    }
}

impl Columns {
    /// The rows after which a freeze is due.
    pub(super) fn due(&self) -> u64 {
        if self.freeze_rows == 0 { u64::from(self.group_rows) } else { self.freeze_rows }
    }
}

/// What a table keeps of its transactions in memory. It is the rows of
/// their reads or writes tracked one by one, and the bytes of their changes
/// held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Bounds {
    pub(super) tracked: usize,
    pub(super) held: usize,
}

impl TableOptions {
    /// What a table of these options keeps of its transactions.
    pub(super) fn bounds(&self) -> Bounds {
        Bounds { tracked: self.tracked_rows.unwrap_or(DEFAULT_TRACKED_ROWS), held: self.held_bytes.unwrap_or(DEFAULT_HELD_BYTES) }
    }
}

/// How a table's statistics are sampled, and when they are gathered again.
/// That is once the changes since the last pass are more than `fraction` of
/// the rows it found, and `rows` more.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Refresh {
    /// How each column's values are sampled.
    pub sampling: Sampling,
    /// The share of the rows.
    pub fraction: f64,
    /// The changes past it.
    pub rows: u64,
}

impl Default for Refresh {
    fn default() -> Self {
        Refresh { sampling: Sampling::default(), fraction: DEFAULT_REFRESH_FRACTION, rows: DEFAULT_REFRESH_ROWS }
    }
}

fn whole(n: impl TryInto<i128>) -> Value {
    Value::Exact(Decimal::new(n.try_into().unwrap_or(i128::MAX), 0))
}

/// The row store's table options, each defaulting to `defaults`'.
pub(super) fn declared(defaults: TableOptions) -> Vec<TableOption> {
    let stats = defaults.statistics;
    vec![
        TableOption::new(
            (OUT_OF_LINE, Kind::Integer { min: 0, max: 1_i128 << 30_i32 }, whole(defaults.out_of_line.unwrap_or(0))),
            Rebuild::Yes,
            "Values of varying width longer than this, in bytes, are kept out of their row's record. Zero means a quarter of a page.",
        ),
        TableOption::new(
            (SAMPLE, Kind::Integer { min: 1, max: 1_000_000 }, whole(stats.sampling.values)),
            Rebuild::No,
            "The most values of each column the statistics sample, a character string by its first 64 characters, a binary string its first 64 octets, a geometry by its envelope.",
        ),
        TableOption::new(
            (BUCKETS, Kind::Integer { min: 1, max: 10_000 }, whole(stats.sampling.buckets)),
            Rebuild::No,
            "The buckets of each column's histogram.",
        ),
        TableOption::new(
            (REFRESH_FRACTION, Kind::Number { min: 0.0_f64, max: 1_000.0_f64 }, Value::Approx(stats.fraction)),
            Rebuild::No,
            "The share of the table's rows changed, and STATISTICS.REFRESH_ROWS more, after which its statistics are gathered again, once a plan has read them since.",
        ),
        TableOption::new(
            (REFRESH_ROWS, Kind::Integer { min: 0, max: i128::from(i64::MAX) }, whole(stats.rows)),
            Rebuild::No,
            "The changes past STATISTICS.REFRESH_FRACTION of the rows after which the statistics are gathered again.",
        ),
        TableOption::new(
            (
                TRACKED_ROWS,
                Kind::Integer { min: 1, max: i128::from(i64::MAX) },
                whole(defaults.tracked_rows.unwrap_or(DEFAULT_TRACKED_ROWS)),
            ),
            Rebuild::No,
            "The rows of a transaction's reads, or writes, of the table tracked one by one to check its commit, and its spatial windows; past them, every row is counted, or the windows one rectangle holding them all, which may refuse a commit that need not be.",
        ),
        TableOption::new(
            (HELD_BYTES, Kind::Integer { min: 4 << 10, max: 1_i128 << 40_i32 }, whole(defaults.held_bytes.unwrap_or(DEFAULT_HELD_BYTES))),
            Rebuild::No,
            "The bytes of a transaction's changes to the table held in memory, to undo them and check others' reads by; past them, changes are written to a spill area, and a committed one's rows kept as each column's least and greatest value.",
        ),
    ]
    .into_iter()
    .chain(defaults.columns.into_iter().flat_map(columns_declared))
    .collect()
}

/// The column store's options of a table, each defaulting to `cols`'.
fn columns_declared(cols: Columns) -> Vec<TableOption> {
    vec![
        columns_option(
            GROUP_ROWS,
            (MIN_GROUP_ROWS.into(), DEFAULT_GROUP_ROWS.into(), whole(cols.group_rows)),
            "The rows of each group a table of the column store freezes; groups frozen before keep theirs.",
        ),
        columns_option(
            FREEZE_ROWS,
            (0, i128::from(i64::MAX), whole(cols.freeze_rows)),
            "The rows committed past the last group after which a table of the column store freezes them. Zero means COLUMNSTORE.GROUP_ROWS.",
        ),
        columns_option(
            FREEZE_DELAY,
            (0, MAX_FREEZE_DELAY.into(), whole(cols.freeze_delay)),
            "The seconds a row of a table of the column store stays as it was written after its commit before it may be frozen, so rows changed soon after are not.",
        ),
        TableOption::new(
            (REWRITE_FRACTION, Kind::Number { min: 0.0_f64, max: 1.0_f64 }, Value::Approx(cols.rewrite_fraction)),
            Rebuild::No,
            "The share of a frozen group's rows changed, deleted or added to, past which a table of the column store writes the group again with them. Zero means never.",
        ),
        TableOption::new(
            (COMPRESSION, Kind::Choice(COMPRESSIONS), Value::Char(if cols.compress { AUTO } else { NONE }.into())),
            Rebuild::No,
            "Whether a table of the column store compresses the chunks of the groups it freezes from then on, each in the encoding that takes fewest bytes by AUTO, or its values as they are by NONE.",
        ),
        TableOption::new(
            (ORDER, Kind::Columns { most: MOST_ORDER }, Value::Char(String::new().into())),
            Rebuild::No,
            "The columns, by commas, by which a table of the column store sorts the rows of each group it freezes, ascending, so a condition on the first skips more of them, groups frozen before sorted again in the background; none, in the order they were written.",
        ),
        TableOption::new(
            (BLOOM, Kind::Columns { most: MOST_ORDER }, Value::Char(String::new().into())),
            Rebuild::No,
            "The columns, by commas, of which a table of the column store keeps a Bloom filter of each 1024 rows of each group it freezes, so an equality or IN on one skips the rows that cannot hold its values, groups frozen before written again so in the background; none if empty.",
        ),
        TableOption::new(
            (LAYOUT, Kind::Choice(LAYOUTS), Value::Char(if cols.pax { PAX } else { COLUMNS }.into())),
            Rebuild::No,
            "How a table of the column store lays out the groups it freezes. COLUMNS puts each column's values on pages of their own, so a scan of a few columns reads only theirs. PAX makes each page a range of rows, a chunk of each column on it, so a row read whole reads one page. Groups frozen before are written again so in the background.",
        ),
    ]
    .into_iter()
    .chain(skipping_declared(cols))
    .collect()
}

/// The column store's options of what its groups keep to skip rows by,
/// each defaulting to `cols`'.
fn skipping_declared(cols: Columns) -> Vec<TableOption> {
    vec![
        TableOption::new(
            (IMPRINTS, Kind::Choice(SWITCH), Value::Char(if cols.imprints { ON } else { OFF }.into())),
            Rebuild::No,
            "Whether a table of the column store keeps, of the groups it freezes from then on, imprints of each column of exact numbers, datetimes or character strings, of each 64 rows the bins of the group's values they fall in, so a comparison, IN or LIKE prefix skips stretches of rows that cannot match within 1024; ON or OFF.",
        ),
        TableOption::new(
            (SKETCH, Kind::Columns { most: MOST_ORDER }, Value::Char(String::new().into())),
            Rebuild::No,
            "The columns, by commas, of which a table of the column store keeps a sketch of each group it freezes, a byte of each row ordered as its value, if the column is VARCHAR and its values are compressed by a table of symbols, so a comparison, IN or LIKE prefix compares the texts of few rows, groups frozen before written again so in the background; none if empty.",
        ),
        TableOption::new(
            (LOAD, Kind::Choice(LOADS), Value::Char(load_name(cols.load).into())),
            Rebuild::No,
            "How a load into a table of the column store holding no row past its groups writes its rows. TREE writes them through the table's tree, frozen into groups in the background as any rows. GROUPS writes each batch straight as a frozen group, seen by others once its transaction commits, on the load's own time. DEFAULT writes as GROUPS if the table has no index, no constraint but NOT NULL and no large object column, else as TREE.",
        ),
    ]
}

/// An option of the column store, a whole number from `min` to `max`,
/// `default` until set, in place.
fn columns_option(name: &str, (min, max, default): (i128, i128, Value), doc: &str) -> TableOption {
    TableOption::new((name, Kind::Integer { min, max }, default), Rebuild::No, doc)
}

/// The encodings, by commas, that `desc` sets its rows to pass through
/// (the database's option `ENCODINGS`).
pub(super) fn encodings_of(desc: &TableDesc) -> String {
    crate::storage::encodings_of(&desc.options).to_owned()
}

/// `base`, how a table's statistics are kept, with the options `desc` sets.
#[must_use]
pub fn refresh_of(desc: &TableDesc, base: Refresh) -> Refresh {
    resolved(desc, TableOptions { statistics: base, ..TableOptions::default() }).statistics
}

/// What a table keeps of its transactions, as `desc` sets it, else `base`.
pub(super) fn bounds_of(desc: &TableDesc, base: Bounds) -> Bounds {
    resolved(desc, TableOptions { tracked_rows: Some(base.tracked), held_bytes: Some(base.held), ..TableOptions::default() }).bounds()
}

/// How a table freezes its rows, as `desc` sets it, else `base`.
pub(super) fn columns_of(desc: &TableDesc, base: Option<Columns>) -> Option<Columns> {
    resolved(desc, TableOptions { columns: base, ..TableOptions::default() }).columns
}

/// The order COLUMNSTORE.ORDER, `value`, names, of `desc`'s columns. It
/// holds those it names that are the table's, and the database checks each
/// is.
fn order_of(desc: &TableDesc, value: &Value) -> Places {
    let Value::Char(names) = value else { return Places::default() };
    let places: Vec<usize> = column_names(names).unwrap_or_default().iter().filter_map(|n| desc.column(n)).collect();
    Places::of(&places)
}

/// The columns COLUMNSTORE.BLOOM or COLUMNSTORE.SKETCH, `value`, names,
/// of `desc`'s columns, in the order of their places, each once.
fn places_of(desc: &TableDesc, value: &Value) -> Places {
    let Value::Char(names) = value else { return Places::default() };
    let mut places: Vec<usize> = column_names(names).unwrap_or_default().iter().filter_map(|n| desc.column(n)).collect();
    places.sort_unstable();
    places.dedup();
    Places::of(&places)
}

/// `base` with the options `desc` sets.
pub(super) fn resolved(desc: &TableDesc, base: TableOptions) -> TableOptions {
    let set = |name: &str| desc.options.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let count = |name: &str| set(name).and_then(|v| if let Value::Exact(d) = v { u64::try_from(d.units).ok() } else { None });
    let size = |name: &str| count(name).and_then(|n| usize::try_from(n).ok());
    let mut out = base;
    if let Some(n) = size(OUT_OF_LINE) {
        out.out_of_line = (n > 0).then_some(n);
    }
    out.statistics.sampling.values = size(SAMPLE).unwrap_or(base.statistics.sampling.values);
    out.statistics.sampling.buckets = size(BUCKETS).unwrap_or(base.statistics.sampling.buckets);
    out.statistics.fraction = set(REFRESH_FRACTION).and_then(Value::as_f64).unwrap_or(base.statistics.fraction);
    out.statistics.rows = count(REFRESH_ROWS).unwrap_or(base.statistics.rows);
    out.tracked_rows = size(TRACKED_ROWS).or(base.tracked_rows);
    out.held_bytes = size(HELD_BYTES).or(base.held_bytes);
    out.columns = base.columns.map(|c| Columns {
        group_rows: count(GROUP_ROWS).and_then(|n| u32::try_from(n).ok()).unwrap_or(c.group_rows),
        freeze_rows: count(FREEZE_ROWS).unwrap_or(c.freeze_rows),
        freeze_delay: count(FREEZE_DELAY).and_then(|n| u32::try_from(n).ok()).unwrap_or(c.freeze_delay),
        rewrite_fraction: set(REWRITE_FRACTION).and_then(Value::as_f64).unwrap_or(c.rewrite_fraction),
        compress: set(COMPRESSION).map_or(c.compress, |v| v.to_string().trim_end() != NONE),
        order: set(ORDER).map_or(c.order, |v| order_of(desc, v)),
        bloom: set(BLOOM).map_or(c.bloom, |v| places_of(desc, v)),
        pax: set(LAYOUT).map_or(c.pax, |v| v.to_string().trim_end() == PAX),
        imprints: set(IMPRINTS).map_or(c.imprints, |v| v.to_string().trim_end() != OFF),
        sketch: set(SKETCH).map_or(c.sketch, |v| places_of(desc, v)),
        load: set(LOAD).map_or(c.load, |v| load_of(&v.to_string())),
    });
    out
}

/// The name COLUMNSTORE.LOAD shows of `load`.
fn load_name(load: LoadTo) -> &'static str {
    match load {
        LoadTo::Default => LOAD_DEFAULT,
        LoadTo::Tree => LOAD_TREE,
        LoadTo::Groups => LOAD_GROUPS,
    }
}

/// The place COLUMNSTORE.LOAD set to `name` says.
fn load_of(name: &str) -> LoadTo {
    match name.trim_end() {
        LOAD_GROUPS => LoadTo::Groups,
        LOAD_TREE => LoadTo::Tree,
        _ => LoadTo::Default,
    }
}
