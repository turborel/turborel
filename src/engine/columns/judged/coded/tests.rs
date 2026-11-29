//! Unit tests of a LIKE judged of texts coded by symbols in place
//! (`coded.rs`, RULES.md D1251).

use std::borrow::Cow;
use std::sync::Arc;

use super::super::super::group::{Group, Pages, Seal};
use super::super::super::prepared::Prepared;
use super::super::super::{Chunk, Fields};
use super::super::Judgment;
use super::*;
use crate::disk::buffer::{BufferPool, FileId};
use crate::engine::{MEMORY_POOL_BYTES, memory_file};
use crate::error::Result;
use crate::index::Probe;
use crate::memory::MemoryBudget;
use crate::storage::{Condition, Conjunct, Conjunction, Row, Threshold};
use crate::value::{CompOp, DataType, Decimal, LikePattern, Spelled, Value};

const INTEGER: DataType = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer };
const URL: DataType = DataType::varying(100);
const TYPES: [DataType; 2] = [INTEGER, URL];
const ROWS: u32 = 7000;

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

/// The pages of `pool`'s `file`, chunks compressed if `compress`.
fn pages(pool: &BufferPool, file: FileId, compress: bool) -> Pages<'_, Plain> {
    Pages {
        pool,
        file,
        capacity: 8192,
        sealing: &Plain,
        compress,
        pax: false,
        imprints: false,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    }
}

/// A web address a row, every nineteenth null, every fourth one address.
fn url(n: u32) -> Value {
    if n.is_multiple_of(19) {
        return Value::Null;
    }
    if n.is_multiple_of(4) {
        return Value::Char("http://often.example/".into());
    }
    Value::Char(format!("http://site{}.example/page{}", n.wrapping_mul(7919) % 300, n.wrapping_mul(104_729) % 50_000).into())
}

/// One of five words a row, every nineteenth null, so a dictionary's.
fn word(n: u32) -> Value {
    if n.is_multiple_of(19) {
        return Value::Null;
    }
    Value::Char(["red", "green", "blue", "a green one", "grey"][index(n % 5)].into())
}

/// A group of `ROWS` rows of a number and the text `text` gives, of `types`.
fn group(pages: &Pages<'_, Plain>, types: &[DataType], text: fn(u32) -> Value) -> (Group, Vec<Row>) {
    let ids: Vec<u64> = (1..=u64::from(ROWS)).collect();
    let rows: Vec<Row> = (0..ROWS).map(|n| vec![Value::Exact(Decimal::new(i128::from(n), 0)), text(n)]).collect();
    (Group::write(pages, types, (&ids, &rows), (&[], &[], &[])).unwrap(), rows)
}

/// `LIKE pattern` of column 1, or NOT LIKE if `not`, as a scan is told it.
fn like(pattern: &str, not: bool) -> Conjunct {
    Conjunct::Like { column: 1, like: Arc::new(Liked::of(&LikePattern::new(pattern, None).unwrap(), not).unwrap()) }
}

/// The rows each run of `group` keeps by `judgment`, of every row and of
/// every third, and the columns decoded to judge them, counted.
fn judged(judgment: &Judgment, group: &Group, pages: &Pages<'_, Plain>, types: &[DataType]) -> (Vec<Vec<u32>>, usize, Prepared) {
    let mut prepared = Prepared::default();
    let (mut out, mut decoded) = (Vec::new(), 0_usize);
    for from in (0..ROWS).step_by(2048) {
        let to = from.saturating_add(2048).min(ROWS);
        for given in [None, Some((0..to.saturating_sub(from)).step_by(3).collect::<Vec<u32>>())] {
            let run = judgment.judge(group, (pages, &mut prepared), (types, (from, to)), given).unwrap();
            decoded = decoded.saturating_add(run.decoded.len());
            out.push(run.kept);
        }
    }
    (out, decoded, prepared)
}

/// The rows of each run, of every row and of every third, of `rows`
/// that `keeps` is true of.
fn expected(rows: &[Row], keeps: &dyn Fn(&Row) -> bool) -> Vec<Vec<u32>> {
    let mut out = Vec::new();
    for from in (0..ROWS).step_by(2048) {
        let to = from.saturating_add(2048).min(ROWS);
        let kept = |r: &u32| keeps(&rows[index(from.saturating_add(*r))]);
        out.push((0..to.saturating_sub(from)).filter(kept).collect());
        out.push((0..to.saturating_sub(from)).step_by(3).filter(kept).collect());
    }
    out
}

/// Asserts what a LIKE kept of each run, `kept`, against the rows the
/// predicate is true of, `wanted`, each list of a run of `ROWS` rows read
/// 2,048 at a time, of every row and then of every third. Of a run that
/// keeps fewer than one row in sixteen the two are the same. Of any
/// other the rows kept hold every row wanted, as a run seen to be given
/// whole keeps rows unjudged, and of one that keeps a row in four or
/// more they hold more, if `nulls` says the run has nulls to keep so.
fn kept_as_wanted(kept: &[Vec<u32>], wanted: &[Vec<u32>], nulls: bool, what: &str) {
    assert_eq!(kept.len(), wanted.len(), "{what}");
    for (n, (given, true_of)) in kept.iter().zip(wanted).enumerate() {
        let from = u32::try_from(n.checked_div(2).unwrap()).unwrap().saturating_mul(2048);
        let rows = index(ROWS.saturating_sub(from).min(2048));
        if true_of.len().saturating_mul(16) < rows {
            assert_eq!(given, true_of, "{what}, run {n}: few rows kept, each judged");
            continue;
        }
        assert!(true_of.iter().all(|r| given.binary_search(r).is_ok()), "{what}, run {n}: every row wanted is kept");
        assert!(given.is_sorted() && given.windows(2).all(|pair| pair[0] != pair[1]), "{what}, run {n}: ascending, each once");
        if nulls && true_of.len().saturating_mul(4) >= rows {
            assert!(given.len() > true_of.len(), "{what}, run {n}: a run given whole is not judged to its end");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1251 (MC/DC). A run is seen to be given
/// whole once at least one in eight of the rows asked are judged and the
/// rate kept of them, carried to all the rows asked, is one row in eight
/// of the run or more. Fewer rows judged tell nothing, though every one
/// was kept. A rate under the share does not tell it, and one at the
/// share does. Of rows an earlier conjunct left, the share is of the run,
/// so nearly every row asked must be kept.
#[test]
fn a_run_is_seen_whole_by_the_rate_kept_of_a_share_of_it() {
    assert!(!whole_by((255, 255), (2048, 2048)), "under one in eight judged, all kept");
    assert!(whole_by((256, 256), (2048, 2048)), "one in eight judged, all kept");
    assert!(!whole_by((31, 256), (2048, 2048)), "one in eight judged, under one in eight of them kept");
    assert!(whole_by((32, 256), (2048, 2048)), "one in eight of them kept");
    assert!(whole_by((300, 2048), (2048, 2048)) && !whole_by((200, 2048), (2048, 2048)), "judged to the end");
    assert!(whole_by((32, 32), (256, 2048)), "an eighth of the run asked, every row of an eighth of those kept");
    assert!(!whole_by((31, 32), (256, 2048)), "one short of it");
}

/// Verifies: [X3.135-1986 §5.14 GR4, GR5] (RULES.md D1251). A scan judges
/// a LIKE and a NOT LIKE of a group of texts coded by symbols in place.
/// Of each run that keeps few rows, of every row and of every third, it
/// keeps the rows whose text the predicate is true of and no null. The
/// patterns are a piece between, a first piece, a last, several pieces,
/// a pattern of no `%`, one nothing matches, `%` alone, and the empty
/// pattern. The empty pattern matches the empty string alone, whose codes
/// are none, and so no null. Of a run that keeps one row in eight or
/// more, which is given whole, it stops judging and keeps the rows left,
/// nulls among them. No column is decoded to judge them, and the steps
/// are made once for the group, whose chunks are many and coded by one
/// table. By its zones a LIKE passes over no part of the group, whatever
/// its pattern.
#[test]
fn a_like_is_judged_of_texts_coded_by_symbols_in_place() {
    let (pool, file) = file();
    let pages = pages(&pool, file, true);
    let (group, rows) = group(&pages, &TYPES, url);
    assert!(group.zones(1).unwrap().unwrap().len() > 8, "many chunks");
    let told = Conjunction(vec![like("zz%", false)]);
    assert_eq!(super::super::super::scan::candidates(&group, Some(&told)).unwrap(), [(0, ROWS)], "a LIKE passes over no part");
    let patterns =
        ["%site12%", "http://site1%", "%page4", "%site1%page%77", "%often%", "http://often.example/", "%nothing%", "%", "h%e%77", ""];
    for (pattern, not) in patterns.into_iter().flat_map(|p| [(p, false), (p, true)]) {
        let conjunct = like(pattern, not);
        let judgment = Judgment::of(Some(&Conjunction(vec![conjunct.clone()])), &TYPES);
        let (kept, decoded, prepared) = judged(&judgment, &group, &pages, &TYPES);
        let wanted = expected(&rows, &|row| conjunct.matches_key(&[&row[1]]));
        kept_as_wanted(&kept, &wanted, true, &format!("{pattern:?}, NOT {not}"));
        assert_eq!((decoded, prepared.stepped.made), (0, 1), "{pattern:?}: nothing decoded, the steps made once");
    }
}

/// Verifies: [DESIGN] RULES.md D1251. A LIKE is judged after the scan's
/// other conjuncts, whatever their order as written or as their zones
/// order them, of the rows they kept, and its column is not decoded for
/// it.
#[test]
fn a_like_is_judged_after_the_other_conjuncts() {
    let (pool, file) = file();
    let pages = pages(&pool, file, true);
    let (group, rows) = group(&pages, &TYPES, url);
    let below = Conjunct::Condition(Condition {
        columns: vec![0],
        probe: Probe::Compare { op: CompOp::Lt, value: Value::Exact(Decimal::new(3000, 0)) },
    });
    let conjunct = like("%site1%", false);
    let mut judgment = Judgment::of(Some(&Conjunction(vec![conjunct.clone(), below.clone()])), &TYPES);
    assert_eq!(judgment.preds.iter().map(|p| p.column).collect::<Vec<_>>(), [0, 1], "the LIKE last");
    judgment.order_by(&[0, 1]);
    assert_eq!(judgment.preds.iter().map(|p| p.column).collect::<Vec<_>>(), [0, 1], "and last however zones order them");
    let (kept, _, prepared) = judged(&judgment, &group, &pages, &TYPES);
    let wanted = expected(&rows, &|row| below.matches_key(&[&row[0]]) && conjunct.matches_key(&[&row[1]]));
    kept_as_wanted(&kept, &wanted, false, "after a comparison");
    assert_eq!(prepared.stepped.made, 1);
    // Of the runs the comparison cuts, one whose every row it keeps is
    // proved by its parts' bounds and decodes nothing (RULES.md D1293).
    let run = judgment.judge(&group, (&pages, &mut Prepared::default()), (&TYPES, (2048, 4096)), None).unwrap();
    assert_eq!(run.decoded.iter().map(|(column, _)| *column).collect::<Vec<_>>(), [0], "the number's column alone is decoded");
    let none = judgment.judge(&group, (&pages, &mut Prepared::default()), (&TYPES, (4096, 6144)), None).unwrap();
    assert!(none.kept.is_empty(), "no row at or past 3000 is given the LIKE");
}

/// The one text of every row not null, every nineteenth null.
fn same(n: u32) -> Value {
    if n.is_multiple_of(19) { Value::Null } else { Value::Char("a green one, the same in every row".into()) }
}

/// A text of its own a row, each as long as the others, none null.
fn of_one_length(n: u32) -> Value {
    Value::Char(format!("item {n:05} is {}", ["green", "black", "white"][index(n % 3)].chars().rev().collect::<String>()).into())
}

/// A table of texts not coded by symbols, with what it is, whether its
/// chunks are compressed, and its texts.
type Case = (&'static str, bool, fn(u32) -> Value);

/// Verifies: [X3.135-1986 §5.14 GR4, GR5] (RULES.md D1251). A scan judges
/// a LIKE and a NOT LIKE of a VARCHAR column's chunks not coded by
/// symbols in place too, by the octets of each text as it was written.
/// The chunks are a dictionary's, chunks not compressed of many texts
/// and of few, texts of one length, and a chunk of one text. Of a run
/// that keeps few rows it keeps the rows the predicate is true of and no
/// null, and of any other every one of them. It decodes no column and
/// makes no steps.
#[test]
fn a_like_is_judged_of_texts_kept_as_written() {
    let (pool, file) = file();
    let cases: [Case; 5] = [
        ("a dictionary", true, word),
        ("not compressed", false, url),
        ("few strings not compressed", false, word),
        ("of one length", false, of_one_length),
        ("one text", true, same),
    ];
    for (what, compress, text) in cases {
        let pages = pages(&pool, file, compress);
        let (group, rows) = group(&pages, &TYPES, text);
        for conjunct in [like("%green%", false), like("%site1%", true), like("item 0%neerg", false), like("%one%same%", true)] {
            let judgment = Judgment::of(Some(&Conjunction(vec![conjunct.clone()])), &TYPES);
            let (kept, decoded, prepared) = judged(&judgment, &group, &pages, &TYPES);
            let wanted = expected(&rows, &|row| conjunct.matches_key(&[&row[1]]));
            kept_as_wanted(&kept, &wanted, false, &format!("{what}: {conjunct:?}"));
            assert_eq!((decoded, prepared.stepped.made), (0, 0), "{what}: nothing decoded, no steps made");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1251. A LIKE of a CHARACTER column,
/// whose strings are padded as they are read, is not judged by the
/// scan, which gives every row for the filter to judge. A chunk coded
/// by symbols whose codes are malformed where they are read is not
/// judged either, though it is where they are not read, and every row
/// asked of it is then kept, once, in the place of those judged before
/// the malformed text.
#[test]
fn a_like_gives_way_of_padded_strings_and_malformed_codes() {
    let (pool, file) = file();
    let pages = pages(&pool, file, true);
    let types = [INTEGER, DataType::character(30)];
    let (group, _) = group(&pages, &types, word);
    let judgment = Judgment::of(Some(&Conjunction(vec![like("%green", false)])), &types);
    assert_eq!(judgment.preds.len(), 1, "told and taken");
    let (kept, decoded, prepared) = judged(&judgment, &group, &pages, &types);
    let every: Vec<u32> = (0..2048).collect();
    assert_eq!(kept[0], every, "every row given");
    assert_eq!(kept[1], every.iter().copied().step_by(3).collect::<Vec<_>>(), "every row asked for given");
    assert_eq!((decoded, prepared.stepped.made), (0, 0), "nothing decoded, no steps made");
    let texts: Vec<Value> = (0..300_u32).map(|k| Value::Char(format!("customer{k}@mail{}.example.com", k % 7).into())).collect();
    let fields = Fields::of(&URL, texts.iter().cloned()).unwrap();
    let mut bytes = fields.alone(&URL, 0, (fields.len(), true)).unwrap();
    let last = bytes.len() - 1;
    bytes[last] = 255;
    let chunk = Chunk::parse(&bytes).unwrap();
    assert!(matches!(chunk.body, Body::Fsst(_)), "coded by symbols");
    let Conjunct::Like { like: within, .. } = like("%mail3%", false) else { panic!("not a LIKE") };
    let (mut stepped, mut out) = (Stepped::default(), vec![5]);
    assert_eq!(liked_of(&chunk, (0, (&within, &crate::kernels::Portable), &mut stepped), (0, 0), &[297, 298], &mut out), Some(()));
    assert_eq!(out, [5, 297], "customer297@mail3, judged before the malformed text");
    let gave = liked_of(&chunk, (0, (&within, &crate::kernels::Portable), &mut stepped), (0, 0), &[297, 298, 299], &mut out);
    assert_eq!((gave, out.as_slice()), (None, [5, 297, 297].as_slice()), "an escape at the end, a row pushed before it");
    assert!(!or_all(gave, &[297, 298, 299], (2, &mut out)), "a chunk that gave way is not judged, nor the LIKE exactly (D1266)");
    assert_eq!(out, [5, 297, 297, 298, 299], "every row of the chunk, once");
    assert!(or_all(Some(()), &[300], (5, &mut out)), "a chunk judged");
    assert_eq!(out, [5, 297, 297, 298, 299], "a chunk judged is as it was judged");
}

/// What judging a run said. That is the rows kept, the conjuncts judged
/// exactly, and the one judged of the first rows alone, with the place it
/// stopped at.
type Said = (Vec<u32>, u64, Option<(u64, u32)>);

/// Each run of `group` judged by `judgment`, of every row and of every
/// third, and what its judging said.
fn vetted(judgment: &Judgment, group: &Group, pages: &Pages<'_, Plain>, types: &[DataType]) -> Vec<Said> {
    let mut prepared = Prepared::default();
    let mut out = Vec::new();
    for from in (0..ROWS).step_by(2048) {
        let to = from.saturating_add(2048).min(ROWS);
        for given in [None, Some((0..to.saturating_sub(from)).step_by(3).collect::<Vec<u32>>())] {
            let run = judgment.judge(group, (pages, &mut prepared), (types, (from, to)), given).unwrap();
            out.push((run.kept, run.exact, run.partly));
        }
    }
    out
}

/// Verifies: [DESIGN] RULES.md D1266. Judging a run says a conjunct was
/// judged exactly only where the conjunct itself was evaluated of every
/// row asked. A LIKE judged to the run's end is said so, and the rows
/// kept are then exactly those it is true of. A LIKE whose judging
/// stopped once the run was seen to be given whole is said to be judged
/// of the rows before a place alone. The rows kept before that place are
/// exactly those it is true of, and those kept from it on are every row
/// the comparison keeps, the LIKE false of some, nulls among them. A
/// comparison told beside the LIKE is said to be judged by its own place
/// whether the LIKE is or not. That holds of a run its parts' bounds
/// prove it of (RULES.md D1293) as of the last run, whose column is
/// decoded to judge it. A LIKE of a CHARACTER column, which the scan does
/// not judge, never is.
#[test]
fn a_like_is_said_judged_exactly_only_of_a_run_judged_to_its_end() {
    let (pool, file) = file();
    let pages = pages(&pool, file, true);
    let (group, rows) = group(&pages, &TYPES, url);
    let below = Conjunct::Condition(Condition {
        columns: vec![0],
        probe: Probe::Compare { op: CompOp::Lt, value: Value::Exact(Decimal::new(6500, 0)) },
    });
    let (mut exact_runs, mut stopped_runs) = (0_usize, 0_usize);
    for (pattern, not) in ["%site12%", "http://site1%", "%often%", "%", "%nothing%"].into_iter().flat_map(|p| [(p, false), (p, true)]) {
        let conjunct = like(pattern, not);
        let judgment = Judgment::of(Some(&Conjunction(vec![conjunct.clone(), below.clone()])), &TYPES);
        let wanted = expected(&rows, &|row| below.matches_key(&[&row[0]]) && conjunct.matches_key(&[&row[1]]));
        let asked = expected(&rows, &|row| below.matches_key(&[&row[0]]));
        let runs = vetted(&judgment, &group, &pages, &TYPES).into_iter().zip(wanted.iter().zip(&asked));
        for (n, ((kept, exact, partly), (true_of, of))) in runs.enumerate() {
            let what = format!("{pattern:?}, NOT {not}, run {n}");
            assert_eq!(exact & 0b10, 0b10, "{what}: the comparison at place 1 is judged of every row");
            assert_eq!(exact & !0b11, 0, "{what}: no conjunct but the two told");
            if exact & 0b01 == 0 {
                let Some((0b01, place)) = partly else { panic!("{what}: a LIKE stopped is said judged of the first rows: {partly:?}") };
                let before = |these: &[u32]| these.iter().copied().filter(|r| *r < place).collect::<Vec<u32>>();
                let from = |these: &[u32]| these.iter().copied().filter(|r| *r >= place).collect::<Vec<u32>>();
                assert_eq!(before(&kept), before(true_of), "{what}: before row {place} the rows kept are those it is true of");
                assert_eq!(from(&kept), from(of), "{what}: from row {place} on every row asked is kept, unjudged");
                assert!(from(&kept).len() > from(true_of).len(), "{what}: and the LIKE is false of some of them");
                stopped_runs = stopped_runs.saturating_add(1);
            } else {
                assert_eq!(partly, None, "{what}: judged to its end");
                assert_eq!(&kept, true_of, "{what}: said exactly judged, so the rows kept are those it is true of");
                exact_runs = exact_runs.saturating_add(1);
            }
        }
    }
    assert!(exact_runs > 8 && stopped_runs > 8, "both kinds of run are met: {exact_runs} judged whole, {stopped_runs} stopped");
    let padded = [INTEGER, DataType::character(30)];
    let (words, _) = self::group(&pages, &padded, word);
    let judgment = Judgment::of(Some(&Conjunction(vec![like("%green", false)])), &padded);
    let said = vetted(&judgment, &words, &pages, &padded);
    assert!(said.iter().all(|(_, exact, partly)| *exact == 0 && partly.is_none()), "a LIKE the scan does not judge");
}

/// Verifies: [DESIGN] RULES.md D1266, D1241. A sort's bound is judged of
/// a run as the test it is now, and never said to be judged exactly,
/// because it may be a tighter test by the time the filter reads the
/// rows. With no value yet it judges nothing, and with one it leaves out
/// the rows past it. The comparison told beside it is said to be judged
/// by its own place both times.
#[test]
fn a_sorts_bound_is_never_said_judged_exactly() {
    let (pool, file) = file();
    let pages = pages(&pool, file, true);
    let (group, _) = group(&pages, &TYPES, word);
    let threshold = Arc::new(Threshold::new(false));
    let bound = Conjunct::Dynamic { column: 0, threshold: Arc::clone(&threshold) };
    let below = Conjunct::Condition(Condition {
        columns: vec![0],
        probe: Probe::Compare { op: CompOp::Lt, value: Value::Exact(Decimal::new(1500, 0)) },
    });
    let judgment = Judgment::of(Some(&Conjunction(vec![bound, below])), &TYPES);
    let unset = judgment.judge(&group, (&pages, &mut Prepared::default()), (&TYPES, (0, 2048)), None).unwrap();
    assert_eq!((unset.kept.len(), unset.exact), (1500, 0b10), "no bound yet: the comparison alone, said by its place");
    threshold.raise(&Value::Exact(Decimal::new(99, 0)));
    let set = judgment.judge(&group, (&pages, &mut Prepared::default()), (&TYPES, (0, 2048)), None).unwrap();
    assert_eq!((set.kept.len(), set.exact), (100, 0b10), "the bound judged, the rows up to it kept, and not said");
}

/// The rows of `these`, each of whose text `text` gives, that `like` keeps.
fn kept_of(like: &Liked, these: &[u32], text: fn(u32) -> Value) -> Vec<u32> {
    let keeps = |r: &u32| if let Value::Char(s) = text(*r) { like.keeps(s.as_bytes()) } else { false };
    these.iter().copied().filter(keeps).collect()
}

/// Kernels that search as the portable ones do and count their searches.
#[derive(Default)]
struct Counted(std::sync::atomic::AtomicUsize);

impl Kernels for Counted {
    fn name(&self) -> &'static str {
        "COUNTED"
    }
    fn find_bytes(&self, haystack: &[u8], needle: &[u8]) -> Option<usize> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::kernels::portable::find::find_bytes(haystack, needle)
    }
}

/// Verifies: [X3.135-1986 §5.14 GR4, GR5] (RULES.md D1358). A LIKE and a
/// NOT LIKE judged of a chunk kept as written, a row at a time, search
/// each text for the pattern's piece between two `%`s by the kernels they
/// are given, except a text too short to take a step of their search.
/// They keep the rows whose text the predicate is true of and no null, of
/// a dictionary's chunk and of one not compressed.
#[test]
fn a_rows_text_is_searched_by_the_kernels_given() {
    for (what, compress) in [("a dictionary", true), ("not compressed", false)] {
        let fields = Fields::of(&URL, (0..400).map(word)).unwrap();
        let bytes = fields.chunk(&URL, 0, (fields.len(), compress)).unwrap();
        let chunk = Chunk::parse(&bytes).unwrap();
        assert!(!matches!(chunk.body, Body::Fsst(_)) && (!compress || matches!(chunk.body, Body::Dictionary { .. })), "{what}");
        for not in [false, true] {
            let Conjunct::Like { like: green, .. } = like("%green%", not) else { panic!("not a LIKE") };
            let (kernels, mut stepped, mut out) = (Counted::default(), Stepped::default(), Vec::new());
            let these: Vec<u32> = (0..400).step_by(3).collect();
            assert_eq!(liked_of(&chunk, (0, (&green, &kernels), &mut stepped), (0, 0), &these, &mut out), Some(()));
            assert_eq!(out, kept_of(&green, &these, word), "{what}, NOT {not}");
            let searched = kernels.0.load(std::sync::atomic::Ordering::Relaxed);
            // A text shorter than the piece less one is searched by no kernels.
            let long = |r: &&u32| if let Value::Char(s) = word(**r) { s.len() >= 4 } else { false };
            assert_eq!(searched, these.iter().filter(long).count(), "{what}: each text not null and long enough searched");
        }
    }
}

/// Kernels that skip as the portable ones do, 64 codes a step, and count
/// their skips.
#[derive(Default)]
struct Skipped(std::sync::atomic::AtomicUsize);

impl Kernels for Skipped {
    fn name(&self) -> &'static str {
        "SKIPPED"
    }
    fn skip_codes(&self, codes: &[u8], len: usize, stops: &crate::kernels::portable::skip::Stops) -> (usize, bool) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::kernels::portable::skip::skip_codes(codes, len, stops)
    }
    fn skip_block(&self) -> usize {
        64
    }
}

/// A customer's address a row, every nineteenth null.
fn customer(n: u32) -> Value {
    if n.is_multiple_of(19) {
        return Value::Null;
    }
    Value::Char(format!("customer{n}@mail{}.example.com", n % 7).into())
}

/// Verifies: [X3.135-1986 §5.14 GR4, GR5] (RULES.md D1359). A LIKE and a
/// NOT LIKE judged of texts coded by symbols skip the codes their machine
/// reads in its start by the kernels they are given, at least once for a
/// text not null. They keep the rows whose text the predicate is true of
/// and no null.
#[test]
fn a_coded_text_is_skipped_by_the_kernels_given() {
    let fields = Fields::of(&URL, (0..300).map(customer)).unwrap();
    let bytes = fields.alone(&URL, 0, (fields.len(), true)).unwrap();
    let chunk = Chunk::parse(&bytes).unwrap();
    assert!(matches!(chunk.body, Body::Fsst(_)), "coded by symbols");
    for not in [false, true] {
        let Conjunct::Like { like: within, .. } = like("%mail3%", not) else { panic!("not a LIKE") };
        let (kernels, mut stepped, mut out) = (Skipped::default(), Stepped::default(), Vec::new());
        let these: Vec<u32> = (0..300).step_by(2).collect();
        assert_eq!(liked_of(&chunk, (0, (&within, &kernels), &mut stepped), (0, 0), &these, &mut out), Some(()));
        assert_eq!(out, kept_of(&within, &these, customer), "NOT {not}");
        let texts = these.iter().filter(|&&r| !r.is_multiple_of(19)).count();
        assert!(kernels.0.load(std::sync::atomic::Ordering::Relaxed) >= texts, "each text skipped");
    }
}

/// What each of `conjuncts`, alone, kept of each run of `group`, the
/// columns decoded to judge it, and the tables of steps made.
fn said(conjuncts: &[Conjunct], group: &Group, pages: &Pages<'_, Plain>) -> Vec<(Vec<Vec<u32>>, usize, usize)> {
    let judge = |conjunct: &Conjunct| {
        let judgment = Judgment::of(Some(&Conjunction(vec![conjunct.clone()])), &TYPES);
        let (kept, decoded, prepared) = judged(&judgment, group, pages, &TYPES);
        (kept, decoded, prepared.stepped.made)
    };
    conjuncts.iter().map(judge).collect()
}

/// Verifies: [X3.135-1986 §5.14 GR5] [ISO/IEC 9075-2:2023 §4.3.2]
/// (RULES.md D1342, D1251, D360, D1183). A LIKE, a NOT LIKE and
/// comparisons, padded and by octets, are judged in place of a group
/// whose chunks are coded by its table of up to 255 symbols. They keep
/// the rows the predicate is true of and decode no column. Of the same
/// group with every other chunk written again in the older form, each
/// holding a table of 64 symbols, they keep the same rows, each chunk
/// judged by the table it is coded by. Of the group with every chunk so,
/// the same holds again, a LIKE's steps then made once, because its
/// chunks' own tables are of the same symbols.
#[test]
fn likes_and_compares_are_judged_of_chunks_written_before_and_after() {
    let (pool, file) = file();
    let pages = pages(&pool, file, true);
    let (group, rows) = group(&pages, &TYPES, url);
    assert!(group.zones(1).unwrap().unwrap().len() > 8, "many chunks");
    let texts: Vec<Value> = rows.iter().map(|r| r[1].clone()).collect();
    let against = |op: CompOp, text: &str| {
        Conjunct::Condition(Condition { columns: vec![1], probe: Probe::Compare { op, value: Value::Char(text.into()) } })
    };
    let conjuncts = [
        like("%site12%", false),
        like("http://site1%", true),
        against(CompOp::Gt, "http://site298"),
        against(CompOp::Eq, "http://site119.example/page4729"),
        Conjunct::Unpadded { column: 1, op: CompOp::Le, octets: b"http://often.example/".to_vec() },
    ];
    let new = said(&conjuncts, &group, &pages);
    for ((kept, decoded, made), conjunct) in new.iter().zip(&conjuncts) {
        let wanted = expected(&rows, &|row| conjunct.matches_key(&[&row[1]]));
        kept_as_wanted(kept, &wanted, false, &format!("{conjunct:?}"));
        assert!(wanted.iter().any(|run| !run.is_empty()), "{conjunct:?} keeps a row");
        assert_eq!((*decoded, *made <= 1), (0, true), "{conjunct:?}: nothing decoded, steps made once at most");
    }
    group.write_before(&pages, (1, &URL), &texts, |n| n % 2 == 1).unwrap();
    for ((kept, decoded, _), (wanted, ..)) in said(&conjuncts, &group, &pages).iter().zip(&new) {
        assert_eq!((kept, *decoded), (wanted, 0), "every other chunk by a table of its own");
    }
    group.write_before(&pages, (1, &URL), &texts, |_| true).unwrap();
    for ((kept, decoded, made), (wanted, _, steps)) in said(&conjuncts, &group, &pages).iter().zip(&new) {
        assert_eq!((kept, *decoded, made), (wanted, 0, steps), "every chunk by a table of its own");
    }
}
