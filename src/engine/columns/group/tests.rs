//! Unit tests of frozen row groups (`group.rs`) and of reading them
//! (`scan.rs`).

use std::borrow::Cow;
use std::sync::Arc;

use super::*;
use crate::disk::buffer::BufferPool;
use crate::engine::columns::scan::{candidates, read_candidates, rows};
use crate::engine::{MEMORY_POOL_BYTES, memory_file};
use crate::index::Probe;
use crate::memory::MemoryBudget;
use crate::storage::Row;
use crate::storage::{Condition, Conjunct, Conjunction, Threshold};
use crate::value::{CompOp, Decimal, Spelled};

mod lanes;
mod records;
mod tabled;
mod truncated;
mod wanted;

const INTEGER: DataType = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer };
const TEXT: DataType = DataType::varying(100);
const TYPES: [DataType; 3] = [INTEGER, TEXT, INTEGER];

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// Pages stored as they are given.
struct Plain;

impl Seal for Plain {
    fn seal(&self, _: u64, content: &[u8]) -> Result<Vec<u8>> {
        Ok(content.to_vec())
    }
    fn open<'a>(&self, _: u64, stored: &'a [u8]) -> Result<Cow<'a, [u8]>> {
        Ok(Cow::Borrowed(stored))
    }
}

fn file() -> (Arc<BufferPool>, FileId) {
    memory_file(&MemoryBudget::new(MEMORY_POOL_BYTES << 4_i32), "a test").unwrap()
}

/// Row `n`. It holds K = n, a text of n mod 13 characters with every
/// seventh null, and n / 100, so its chunks are in order of it.
fn row(n: i128) -> Row {
    let text = if n.checked_rem(7) == Some(0) {
        Value::Null
    } else {
        Value::Char("t".repeat(usize::try_from(n.checked_rem(13).unwrap()).unwrap()).into())
    };
    vec![int(n), text, int(n.checked_div(100).unwrap())]
}

/// Writes rows `0..count`, with ids from `first` by `step`, and checks
/// what is read back.
fn written(pages: &Pages<'_, Plain>, (first, step): (u64, u64), count: i128) -> Group {
    let ids: Vec<RowId> =
        (0..u64::try_from(count).unwrap()).map(|n| n.checked_mul(step).and_then(|d| d.checked_add(first)).unwrap()).collect();
    let all: Vec<Row> = (0..count).map(row).collect();
    let group = Group::write(pages, &TYPES, (&ids, &all), (&[], &[], &[])).unwrap();
    assert_eq!((group.first, group.last, group.rows), (first, *ids.last().unwrap(), u32::try_from(count).unwrap()));
    assert_eq!(group.row_ids(pages).unwrap(), ids);
    let parts = |zones: &Vec<Zone>| zones.iter().map(|z| z.parts.len()).sum::<usize>();
    assert!(count < 1000 || group.columns.iter().flatten().all(|zones| parts(zones) > 1), "columns span parts");
    assert!(count < 1000 || group.columns.iter().flatten().any(|zones| zones.len() > 1), "a column spans pages");
    for n in [0_usize, 1, 999, ids.len().saturating_sub(1)].into_iter().filter(|&n| n < ids.len()) {
        let at = group.position(pages, ids[n]).unwrap().unwrap();
        assert_eq!(usize::try_from(at).unwrap(), n);
        let k = group.value(pages, (0, &INTEGER), at).unwrap();
        assert_eq!(k.to_string(), n.to_string());
        let text = group.value(pages, (1, &TEXT), at).unwrap();
        assert_eq!(text.to_string(), row(i128::try_from(n).unwrap())[1].to_string());
    }
    if step > 1 {
        assert_eq!(group.position(pages, first.saturating_add(1)).unwrap(), None, "an id between");
    }
    assert_eq!(group.position(pages, ids.last().unwrap().saturating_add(1)).unwrap(), None, "past its last");
    group
}

/// Verifies: [DESIGN] RULES.md D31, frozen row groups. Rows written read
/// back by position and by row id, whether every id between first and
/// last is the group's or not, with a column on many pages and nulls and
/// texts among them. Its header read back from its pages gives the same
/// group.
#[test]
fn groups_read_back() {
    let (pool, file) = file();
    let pages = Pages {
        pool: &pool,
        file,
        capacity: 1024,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: true,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    for (first, step) in [(100_u64, 1_u64), (7, 3)] {
        let group = written(&pages, (first, step), 4000);
        assert_eq!(group.ids.is_empty(), step == 1, "ids kept only if not every one");
        let back = read(&pages, group.header[0], &TYPES, None).unwrap();
        assert_eq!(
            (back.first, back.last, back.rows, back.ids.clone(), back.header.clone()),
            (group.first, group.last, group.rows, group.ids.clone(), group.header.clone())
        );
        let bounds = |g: &Group| {
            g.columns.iter().flatten().flatten().map(|z| (z.run, z.nulls, format!("{:?} {:?}", z.bounds, z.parts))).collect::<Vec<_>>()
        };
        assert_eq!(bounds(&back), bounds(&group));
        assert!(group.pages().unwrap().len() > group.header.len());
    }
}

/// Checks that a condition of two columns keeps the parts the first may
/// match, the second's values being anywhere in the group (RULES.md D511).
/// Every row it matches is among them, and they are fewer than all.
fn two_columns_keep_the_parts_the_first_may_match(group: &Group, pages: &Pages<'_, Plain>) {
    let two = Condition { columns: vec![0, 2], probe: Probe::Prefix { equal: vec![int(1)], then: None } };
    let of_two = candidates(group, Some(&Conjunction::of(two.clone()))).unwrap();
    let all = rows(group, pages, &TYPES, &[0, 1, 2], (0, 4000)).unwrap();
    for (n, _) in all.iter().enumerate().filter(|(_, r)| two.matches(r)) {
        let at = u32::try_from(n).unwrap();
        assert!(of_two.iter().any(|&(from, to)| from <= at && at < to), "row {n}");
    }
    assert!(of_two.iter().map(|(from, to)| to.saturating_sub(*from)).sum::<u32>() < 4000, "{of_two:?}");
}

/// Verifies: [DESIGN] RULES.md D31, zone maps. A condition on one column
/// reads only the runs of the parts of chunks it may match. Of two
/// conditions, only those both may match are read. IS NULL, IS NOT NULL
/// and IN are judged too. The rows of a run hold the columns asked for,
/// the others null. With no condition, or one of two columns, every row
/// is a candidate.
#[test]
fn scans_skip_chunks_a_condition_cannot_match() {
    let (pool, file) = file();
    let pages = Pages {
        pool: &pool,
        file,
        capacity: 512,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: true,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    let group = written(&pages, (1, 1), 4000);
    let between = Condition {
        columns: vec![2],
        probe: Probe::Range { equal: Vec::new(), low: Box::new((CompOp::Ge, int(10))), high: Box::new((CompOp::Le, int(11))) },
    };
    let runs = candidates(&group, Some(&Conjunction::of(between.clone()))).unwrap();
    let read: u32 = runs.iter().map(|(from, to)| to.saturating_sub(*from)).sum();
    // The parts holding them are of 1,024 rows each. Rows 1,000 to 1,199
    // lie in the first two, though a chunk of runs holds thousands of rows.
    assert_eq!(read, 2048, "the 200 rows of 10 and 11 and their parts', not all 4000");
    let found: Vec<Row> =
        runs.iter().flat_map(|&run| rows(&group, &pages, &TYPES, &[0, 2], run).unwrap()).filter(|r| between.matches(r)).collect();
    assert_eq!(found.len(), 200);
    assert!(found.iter().all(|r| r[1].is_null()), "a column not asked for is null");
    assert_eq!(candidates(&group, None).unwrap(), vec![(0, 4000)]);
    two_columns_keep_the_parts_the_first_may_match(&group, &pages);
    let none = Condition { columns: vec![2], probe: Probe::Compare { op: CompOp::Gt, value: int(100) } };
    assert!(candidates(&group, Some(&Conjunction::of(none))).unwrap().is_empty(), "no chunk may match");
    // Of two conditions, the chunks both may match are kept. K below 1,050
    // keeps the runs of 10 and 11 that begin before it.
    let below = Condition { columns: vec![0], probe: Probe::Compare { op: CompOp::Lt, value: int(1050) } };
    let both_runs =
        candidates(&group, Some(&Conjunction(vec![Conjunct::Condition(between.clone()), Conjunct::Condition(below.clone())]))).unwrap();
    let first: u32 = both_runs.iter().map(|(from, to)| to.saturating_sub(*from)).sum();
    assert!(first > 0 && first < read, "fewer than of one alone: {first} of {read}");
    assert!(both_runs.iter().all(|&(from, _)| from < 1050), "{both_runs:?}");
    let above = Condition { columns: vec![0], probe: Probe::Compare { op: CompOp::Gt, value: int(3000) } };
    assert!(
        candidates(&group, Some(&Conjunction(vec![Conjunct::Condition(between), Conjunct::Condition(above)]))).unwrap().is_empty(),
        "no chunk both may match"
    );
    assert_eq!(candidates(&group, Some(&Conjunction(Vec::new()))).unwrap(), vec![(0, 4000)], "no condition");
    // K has no null, so IS NULL keeps no chunk and IS NOT NULL every one.
    // IN of two values keeps their parts, each value's in at most two.
    let null = |not| Conjunction(vec![Conjunct::Null { column: 0, not }]);
    assert!(candidates(&group, Some(&null(false))).unwrap().is_empty(), "no null");
    assert_eq!(candidates(&group, Some(&null(true))).unwrap(), vec![(0, 4000)]);
    let listed = Conjunction(vec![Conjunct::In { column: 2, values: vec![int(10), int(30)] }]);
    let kept: u32 = candidates(&group, Some(&listed)).unwrap().iter().map(|(from, to)| to.saturating_sub(*from)).sum();
    assert!((200..4000).contains(&kept), "the parts of the 200 rows of 10 and 30, not all: {kept}");
}

/// Verifies: [DESIGN] RULES.md D379, a top-N's bound told the scan. With
/// no bound yet, every chunk is a candidate. Ascending and raised to
/// 1,500, only the chunks of K up to it are, every row of them kept and
/// none judged. Raised below the group's least, none are, and the group's
/// summary rules it out. Descending, the chunks of K from the bound on
/// are. (D1187) A bound of a key by octets, of the texts, rules out every
/// chunk and the group where their greatest has the lesser octet. It
/// rules out none where the bound is a prefix of it or the least is the
/// empty string.
#[test]
fn a_top_bound_skips_chunks_past_it() {
    let (pool, file) = file();
    let pages = Pages {
        pool: &pool,
        file,
        capacity: 512,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: false,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    let group = written(&pages, (1, 1), 4000);
    let read = |t: &Arc<Threshold>| {
        let told = Conjunction(vec![Conjunct::Dynamic { column: 0, threshold: Arc::clone(t) }]);
        candidates(&group, Some(&told)).unwrap().iter().map(|(from, to)| to.saturating_sub(*from)).sum::<u32>()
    };
    let ascending = Arc::new(Threshold::new(false));
    assert_eq!(read(&ascending), 4000, "no bound yet");
    ascending.raise(&int(1500));
    let kept = read(&ascending);
    assert!((1500..4000).contains(&kept), "the chunks of K up to 1,500: {kept}");
    ascending.raise(&int(-1));
    assert_eq!(read(&ascending), 0, "below the least");
    let told = Conjunction(vec![Conjunct::Dynamic { column: 0, threshold: Arc::clone(&ascending) }]);
    assert!(!Summary::of(&group, group.header[0]).unwrap().may_match(Some(&told)), "the group ruled out");
    let descending = Arc::new(Threshold::new(true));
    descending.raise(&int(3500));
    let from = read(&descending);
    assert!((500..4000).contains(&from), "the chunks of K from 3,500: {from}");
    let by_octets = |down: bool, bound: &str| {
        let threshold = Arc::new(Threshold::new(down).by_octets());
        threshold.raise(&Value::Char(bound.into()));
        let texts = Conjunction(vec![Conjunct::Dynamic { column: 1, threshold }]);
        let rows: u32 = candidates(&group, Some(&texts)).unwrap().iter().map(|(first, end)| end.saturating_sub(*first)).sum();
        (rows, Summary::of(&group, group.header[0]).unwrap().may_match(Some(&texts)))
    };
    assert_eq!(by_octets(true, "u"), (0, false), "every text is before it by octets");
    assert_eq!(by_octets(true, "t"), (4000, true), "the bound is a prefix of the greatest");
    assert_eq!(by_octets(false, "a"), (4000, true), "the empty text is before it");
}

/// Verifies: [DESIGN] RULES.md D31, frozen row groups. A group of no rows,
/// or of rows not of its types, is refused. A header of another format,
/// of other columns, or cut short, is refused with SQLCODE -916.
#[test]
fn what_groups_refuse() {
    let (pool, file) = file();
    let pages = Pages {
        pool: &pool,
        file,
        capacity: 1024,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: true,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    let none: &[Row] = &[];
    assert_eq!(Group::write(&pages, &TYPES, (&[], none), (&[], &[], &[])).err().map(|e| e.code), Some(Code::Api));
    let wrong = vec![vec![Value::Char("x".into()), Value::Null, int(1)]];
    assert!(Group::write(&pages, &TYPES, (&[1], &wrong), (&[], &[], &[])).is_err(), "not of its types");
    let group = written(&pages, (1, 1), 10);
    assert_eq!(read(&pages, group.header[0], &TYPES[..2], None).err().map(|e| e.code), Some(Code::Corrupt), "other columns");
    let mut written_pages = Vec::new();
    let other = put_chain(&pages, &[9, 1, 2], &mut written_pages).unwrap();
    assert_eq!(read(&pages, other[0], &TYPES, None).err().map(|e| e.code), Some(Code::Corrupt), "another format");
    let short = put_chain(&pages, &[GROUP_FORMAT, 1, 2], &mut written_pages).unwrap();
    assert_eq!(read(&pages, short[0], &TYPES, None).err().map(|e| e.code), Some(Code::Corrupt), "cut short");
    pages.free(&written_pages);
}

/// Verifies: [DESIGN] RULES.md D31, COLUMNSTORE.ORDER. A group of rows in
/// another order than their ids', with every id between its least and
/// greatest among them, keeps its ids in its rows' order and its rows'
/// positions by id. Each row is found by its id, an id not its is found
/// nowhere, and its least and greatest ids are its range. Read back from
/// its header, it is alike, the columns its rows are sorted by too.
#[test]
fn groups_of_rows_out_of_order_read_back() {
    let (pool, file) = file();
    let pages = Pages {
        pool: &pool,
        file,
        capacity: 1024,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: true,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    let count = 4000_u64;
    let ids: Vec<RowId> = (0..count).map(|n| n.checked_mul(7).unwrap().checked_rem(count).unwrap().checked_add(100).unwrap()).collect();
    let all: Vec<Row> = (0..4000).map(row).collect();
    let group = Group::write(&pages, &TYPES, (&ids, &all), (&[1, 0], &[], &[])).unwrap();
    assert_eq!((group.first, group.last), (100, 4099));
    assert!(group.sorted() && !group.ids.is_empty(), "its ids kept, and positions by id");
    assert_eq!(group.row_ids(&pages).unwrap(), ids);
    for n in [0_usize, 1, 2, 1500, 3999] {
        assert_eq!(group.position(&pages, ids[n]).unwrap(), Some(u32::try_from(n).unwrap()));
    }
    assert_eq!(group.position(&pages, 4100).unwrap(), None);
    let back = read(&pages, group.header[0], &TYPES, None).unwrap();
    assert_eq!((back.ids.clone(), back.by_id.clone()), (group.ids.clone(), group.by_id.clone()));
    assert_eq!(back.order, vec![1, 0], "the columns its rows are sorted by");
}

/// The rows of `runs`, as a count.
fn count_of(runs: &[(u32, u32)]) -> u32 {
    runs.iter().map(|(from, to)| to.saturating_sub(*from)).sum()
}

/// Verifies: [DESIGN] RULES.md D31, COLUMNSTORE.BLOOM. A group with Bloom
/// filters of two columns keeps one of each part of them, on pages of
/// their own, and reads them back from its header. An equality or IN of
/// one of them reads only the parts that may hold its values, and none
/// for a value within their bounds but not among them. The row asked for
/// is among those read. A condition of another kind, or of a column
/// without filters, reads as the bounds say.
#[test]
fn groups_skip_parts_by_their_filters() {
    let (pool, file) = file();
    let pages = Pages {
        pool: &pool,
        file,
        capacity: 1024,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: false,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    let ids: Vec<RowId> = (1..=4000_u64).collect();
    let all: Vec<Row> = (0..4000).map(row).collect();
    let group = Group::write(&pages, &TYPES, (&ids, &all), (&[], &[0, 1], &[])).unwrap();
    assert_eq!(group.blooms().unwrap(), vec![0, 1]);
    let filters = group.zones(0).unwrap().unwrap().iter().flat_map(|z| &z.parts).filter_map(|p| p.filter).count();
    assert_eq!(filters, group.zones(0).unwrap().unwrap().iter().map(|z| z.parts.len()).sum::<usize>(), "one of each part");
    let back = read(&pages, group.header[0], &TYPES, None).unwrap();
    assert_eq!(back.blooms().unwrap(), vec![0, 1], "read back");
    assert!(group.pages().unwrap().len() > written(&pages, (1, 1), 4000).pages().unwrap().len(), "on pages of their own");
    let equal = |column: usize, value: Value| {
        let c = Condition { columns: vec![column], probe: Probe::Compare { op: CompOp::Eq, value } };
        read_candidates(&group, &pages, Some(&Conjunction::of(c))).unwrap()
    };
    let one = equal(0, int(2500));
    assert!(count_of(&one) <= PART_ROWS, "one part: {one:?}");
    assert!(one.iter().any(|&(from, to)| (from..to).contains(&2500)));
    assert!(equal(1, Value::Char("ta".into())).is_empty(), "within the bounds, among none");
    assert_eq!(count_of(&equal(1, Value::Char("tttt  ".into()))), 4000, "in every part, padded");
    let listed = Conjunction(vec![Conjunct::In { column: 0, values: vec![int(5), int(3999), Value::Null] }]);
    assert!(count_of(&read_candidates(&group, &pages, Some(&listed)).unwrap()) <= PART_ROWS * 2, "two parts");
    let range = Condition { columns: vec![0], probe: Probe::Compare { op: CompOp::Gt, value: int(10) } };
    let by_range = Conjunction::of(range);
    assert_eq!(read_candidates(&group, &pages, Some(&by_range)).unwrap(), candidates(&group, Some(&by_range)).unwrap(), "not an equality");
    let unfiltered = Condition { columns: vec![2], probe: Probe::Compare { op: CompOp::Eq, value: int(7) } };
    let of_two = Conjunction::of(unfiltered);
    assert_eq!(read_candidates(&group, &pages, Some(&of_two)).unwrap(), candidates(&group, Some(&of_two)).unwrap(), "no filters");
}

/// Verifies: [DESIGN] RULES.md D31, a group's summary. Written as a
/// directory holds it, it reads back alike, with its bounds of the
/// group's chunks. Two one after another read back as two. One cut short,
/// of other columns, or of bounds of another format, is refused with
/// SQLCODE -916. A group no condition may match by it is told so.
#[test]
fn summaries_read_back() {
    let (pool, file) = file();
    let pages = Pages {
        pool: &pool,
        file,
        capacity: 1024,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: true,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    let group =
        Group::write(&pages, &TYPES, (&(1..=4000_u64).collect::<Vec<_>>(), &(0..4000).map(row).collect::<Vec<_>>()), (&[1], &[0], &[]))
            .unwrap();
    let summary = Summary::of(&group, group.header[0]).unwrap();
    let mut bytes = Vec::new();
    put_summary(&mut bytes, &summary, &TYPES).unwrap();
    put_summary(&mut bytes, &summary, &TYPES).unwrap();
    let back = read_summaries(&bytes, &TYPES).unwrap();
    assert_eq!(back.len(), 2);
    assert_eq!(format!("{:?}", back[0]), format!("{summary:?}"));
    assert_eq!((back[0].order.clone(), back[0].blooms.clone(), back[0].rows), (vec![1], vec![0], 4000));
    assert_eq!(back[0].columns[0].bounds.as_ref().map(|(l, g)| (l.to_string(), g.to_string())), Some(("0".to_owned(), "3999".to_owned())));
    let code = |b: &[u8], types: &[DataType]| read_summaries(b, types).err().map(|e| e.code);
    assert_eq!(code(&bytes[..bytes.len().saturating_sub(3)], &TYPES), Some(Code::Corrupt), "cut short");
    assert_eq!(code(&bytes, &TYPES[..2]), Some(Code::Corrupt), "other columns");
    let one = bytes.len() >> 1_u32;
    // The first column's bounds flag comes after the header page, extent,
    // ids, rows, order of one, blooms of one, sketched of none, the layout,
    // and the column count and its nulls.
    let flag = 8 + 24 + 8 + 8 + 4 + 4 + 4 + 4 + 4 + 4 + 1 + 4 + 4;
    let mut other = bytes[..one].to_vec();
    other[flag] = 2;
    assert_eq!(code(&other, &TYPES), Some(Code::Corrupt), "bounds of another format");
    let above = Conjunction::of(Condition { columns: vec![0], probe: Probe::Compare { op: CompOp::Gt, value: int(5000) } });
    assert!(!summary.may_match(Some(&above)) && summary.may_match(None));
    let null = Conjunction(vec![Conjunct::Null { column: 0, not: false }]);
    assert!(!summary.may_match(Some(&null)), "K has no null");
    let two = Conjunction::of(Condition { columns: vec![0, 2], probe: Probe::Prefix { equal: vec![int(1)], then: None } });
    assert!(summary.may_match(Some(&two)), "of two columns, not judged");
}

/// Verifies: [DESIGN] RULES.md D31, the hybrid layout. A group written so
/// reads back, by position and by row id, as the column layout's does.
/// Each page holds a chunk of each column of the same rows, so it is on
/// fewer pages, each listed once. Its rows read by runs, and the runs a
/// condition may match, are those of the column layout's. Its header says
/// its layout. A row whose chunks fit no page together is written as a
/// chunk of each column on a page of its own, and read back alike.
#[test]
fn pax_groups_read_back_as_columns_do() {
    let (pool, file) = file();
    let columns = Pages {
        pool: &pool,
        file,
        capacity: 1024,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: false,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    let pax = Pages { pax: true, ..columns };
    let (by_columns, hybrid) = (written(&columns, (100, 1), 4000), written(&pax, (100, 1), 4000));
    assert!(hybrid.pax && !by_columns.pax && read(&pax, hybrid.header[0], &TYPES, None).unwrap().pax);
    for (zones, others) in hybrid.columns.iter().flatten().zip(hybrid.columns.iter().flatten().skip(1)) {
        let place = |z: &Zone| (z.run.first, z.run.rows, z.run.page);
        assert_eq!(zones.iter().map(place).collect::<Vec<_>>(), others.iter().map(place).collect::<Vec<_>>(), "a page a range of rows");
    }
    let pages = hybrid.pages().unwrap();
    assert!(pages.windows(2).all(|w| w[0] != w[1]), "each page once");
    assert_eq!(pages.len(), hybrid.zones(0).unwrap().unwrap().len() + hybrid.header.len());
    let read_all = |g: &Group, p: &Pages<'_, Plain>| rows(g, p, &TYPES, &[0, 1, 2], (0, 4000)).unwrap();
    assert_eq!(format!("{:?}", read_all(&hybrid, &pax)), format!("{:?}", read_all(&by_columns, &columns)));
    let between = Condition {
        columns: vec![2],
        probe: Probe::Range { equal: Vec::new(), low: Box::new((CompOp::Ge, int(10))), high: Box::new((CompOp::Le, int(11))) },
    };
    let matched = |g: &Group, p: &Pages<'_, Plain>| -> Vec<Row> {
        let runs = read_candidates(g, p, Some(&Conjunction::of(between.clone()))).unwrap();
        runs.iter().flat_map(|&run| rows(g, p, &TYPES, &[0, 2], run).unwrap()).filter(|r| between.matches(r)).collect()
    };
    assert_eq!(format!("{:?}", matched(&hybrid, &pax)), format!("{:?}", matched(&by_columns, &columns)));
    // Texts of 120 characters are not compressed, so such a row's chunks
    // take more than a page of 150 bytes together. Rows of 5 characters
    // fit with the next.
    let small = Pages { capacity: 150, compress: false, ..pax };
    let text = |n: i128| Value::Char("w".repeat(if n % 3 == 0 { 120 } else { 5 }).into());
    let long: Vec<Row> = (0..40).map(|n| vec![int(n), text(n), int(n)]).collect();
    let ids: Vec<RowId> = (1..=40).collect();
    let group = Group::write(&small, &TYPES, (&ids, &long), (&[], &[], &[])).unwrap();
    assert!(
        group.zones(1).unwrap().unwrap().iter().any(|z| z.run.len == 0) && group.zones(1).unwrap().unwrap().iter().any(|z| z.run.len > 0),
        "apart and together"
    );
    assert_eq!(format!("{:?}", rows(&group, &small, &TYPES, &[0, 1, 2], (0, 40)).unwrap()), format!("{long:?}"));
}
