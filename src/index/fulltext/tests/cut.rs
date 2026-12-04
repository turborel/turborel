//! Unit tests of a full-text index's searches cut into parts by row. Each
//! probe's parts hold what its search finds, each document once, and a
//! copy of the same documents added in another order, or filled beside a
//! writer, holds the same parts cut where the first was (RULES.md D1578,
//! D1508, R-TEST-1, R-TEST-2).

use super::*;
use crate::fulltext::matches::TextMatches;
use crate::fulltext::shipped::Frozen;
use crate::fulltext::types::Contains;
use crate::functions::ScalarRef;
use crate::index::InTurn;
use crate::index::cut_check::{alike, covering, sorted};

/// The probe of TEXT_MATCHES(column, `words`).
fn matching(words: &str) -> Probe {
    let function = ScalarRef(Arc::new(TextMatches));
    Probe::Predicate { predicate: Box::new(Predicate { function, column: 0, argument: Some(0) }), value: Value::Char(words.into()) }
}

/// The probe of CONTAINS(column, `pattern`).
fn containing(pattern: &str) -> Probe {
    let function = ScalarRef(Arc::new(Contains));
    Probe::Predicate { predicate: Box::new(Predicate { function, column: 0, argument: Some(0) }), value: Value::Char(pattern.into()) }
}

/// The rows a test's index holds documents of.
const ROWS: u64 = 3_000;

/// The document of `row`: a word of its own, one of a few, a common
/// word, a rare one in every hundredth row, and a second version of every
/// seventh row.
fn documents() -> Vec<(Key, RowId)> {
    let mut out = Vec::new();
    for row in 0..ROWS {
        let rare = if row % 100 == 37 { " rare" } else { "" };
        let text = format!("own{row} kind{} common the words{rare}", row % 11);
        out.push((doc(&text), row));
        if row % 7 == 0 {
            out.push((doc(&text), row));
        }
    }
    out
}

/// An index of `entries` inserted in their order.
fn inserted(entries: Vec<(Key, RowId)>) -> Arc<FullTextIndex> {
    let index = index();
    for (key, row) in entries {
        index.insert(key, row).unwrap();
    }
    index
}

/// The probes a test cuts, of every kind the index answers.
fn probes() -> Vec<Probe> {
    vec![
        Probe::All,
        matching("common"),
        matching("kind3 common"),
        matching("common words"),
        matching("rare common"),
        matching("the"),
        containing(r#""common" & "kind4""#),
        containing(r#""common the words""#),
        containing(r#""rare" | "kind9""#),
        containing(r#"("common") NEAR ("words") WITHIN 2 WORDS"#),
        containing(r#""common" & NOT "kind2""#),
    ]
}

/// As `Arc<dyn Index>`.
fn dynamic(index: &Arc<FullTextIndex>) -> Arc<dyn Index> {
    Arc::<FullTextIndex>::clone(index)
}

/// Verifies: [DESIGN] RULES.md D1578, D297. Every probe the index answers
/// is cut into parts that together hold what its search finds, each
/// document once, no more cuts than asked, and more than one part holds
/// some wherever it is cut. Every document, a common word and CONTAINS
/// are cut; a rare word's few blocks may be one part.
#[test]
fn every_probe_is_cut_into_parts_holding_its_documents() {
    let index = inserted(documents());
    for probe in probes() {
        for most in [2, 4, 16] {
            let (cuts, parts) = covering(&dynamic(&index), &probe, most);
            assert!(cuts.len() <= most, "{probe:?} {most}: {} cuts", cuts.len());
            let holding = parts.iter().filter(|part| !part.is_empty()).count();
            assert!(holding > 1 || cuts.is_empty(), "{probe:?} {most}: {holding} parts hold some");
        }
    }
    for probe in [Probe::All, matching("common"), matching("common words"), containing(r#""common" & "kind4""#)] {
        assert!(!index.cut_rows(&probe, 8).unwrap().is_empty(), "{probe:?} is cut");
    }
}

/// Whether `index` cuts `probe` into 8 parts at all.
fn cut(index: &Arc<dyn Index>, probe: &Probe) -> bool {
    !index.cuts(probe, 8).unwrap().is_empty()
}

/// Verifies: [DESIGN] RULES.md D1578, D1577, D1508. A copy of the same
/// documents added against row order, and one filled beside writers in
/// pieces, numbered alike by their rows, cut at the first's cuts, holds
/// the same documents part by part, though their blocks split elsewhere.
#[test]
fn copies_added_in_other_orders_hold_the_same_parts() {
    let index = dynamic(&inserted(documents()));
    let against = dynamic(&inserted(documents().into_iter().rev().collect()));
    let filled = super::index();
    filled.add_batches(&mut documents().into_iter().map(|entry| filled.prepare(entry)), &InTurn(&*filled), 4_000).unwrap();
    let filled = dynamic(&filled);
    for probe in probes() {
        assert!(alike(&index, &against, &probe, 8) > 1 || !cut(&index, &probe), "{probe:?}");
        assert!(alike(&index, &filled, &probe, 8) > 1 || !cut(&index, &probe), "{probe:?} filled");
        assert!(alike(&against, &index, &probe, 8) > 1 || !cut(&against, &probe), "{probe:?} cut on the other");
    }
}

/// Verifies: [DESIGN] RULES.md D1578, the boundaries. An empty index cuts
/// into one part holding nothing; one document is in one part; documents
/// all alike are cut like any; asked for one part, a probe is in one or
/// few; a part past a cut of the last row holds nothing; null words and a
/// probe it does not answer are not cut, or nothing.
#[test]
fn boundary_indexes_cut_whole_and_null_or_unanswered_probes_find_nothing() {
    let empty = dynamic(&index());
    for probe in probes() {
        let (cuts, parts) = covering(&empty, &probe, 4);
        assert!(cuts.is_empty() && parts.iter().all(Vec::is_empty), "{probe:?}");
    }
    let one = dynamic(&inserted(vec![(doc("common alone"), 42)]));
    let (_, parts) = covering(&one, &matching("common"), 4);
    assert_eq!(parts.iter().flatten().count(), 1);
    let same = dynamic(&inserted((0..ROWS).map(|row| (doc("common words"), row)).collect()));
    assert!(alike(&same, &dynamic(&inserted((0..ROWS).rev().map(|row| (doc("common words"), row)).collect())), &Probe::All, 4) > 1);
    let index = dynamic(&inserted(documents()));
    for probe in probes() {
        covering(&index, &probe, 1);
    }
    let last =
        Arc::clone(&index).ranges_at(&Probe::All, &[ROWS.div_euclid(2).to_be_bytes().to_vec(), RowId::MAX.to_be_bytes().to_vec()]).unwrap();
    let counts: Vec<usize> = last.into_iter().map(|part| sorted(part).len()).collect();
    assert_eq!(counts.len(), 3);
    assert_eq!(counts[2], 0, "no row past the last");
    assert_eq!(counts[0] + counts[1], usize::try_from(ROWS).unwrap());
    let null = Probe::Predicate {
        predicate: Box::new(Predicate { function: ScalarRef(Arc::new(TextMatches)), column: 0, argument: Some(0) }),
        value: Value::Null,
    };
    let (_, nulls) = covering(&index, &null, 4);
    assert!(nulls.iter().all(Vec::is_empty), "null words find nothing in any part");
    assert_eq!(index.cuts(&Probe::Columns(Vec::new()), 4), None);
    assert!(Arc::clone(&index).ranges_at(&Probe::Columns(Vec::new()), &[]).is_none());
}

/// Verifies: [DESIGN] RULES.md D1578, R-ERR-2. Cuts that do not ascend, or
/// that are not rows, cut nothing.
#[test]
fn cuts_not_ascending_are_refused() {
    let index = dynamic(&inserted(documents()));
    let (four, five) = (4_u64.to_be_bytes().to_vec(), 5_u64.to_be_bytes().to_vec());
    assert!(Arc::clone(&index).ranges_at(&Probe::All, &[five.clone(), four.clone()]).is_none());
    assert!(Arc::clone(&index).ranges_at(&Probe::All, &[four.clone(), four]).is_none());
    assert!(Arc::clone(&index).ranges_at(&matching("common"), &[vec![1, 2, 3]]).is_none());
    assert!(Arc::clone(&index).ranges_at(&Probe::All, &[five]).is_some());
}

/// Verifies: [DESIGN] RULES.md D1578. The cuts of TEXT_MATCHES are those
/// of its term of fewest documents, so its parts each read about as many
/// of its postings, or the number entries' where the term's few blocks
/// would cut it into fewer parts, as a rare word's one block would.
///
/// MC/DC of `cut_range`'s choice of the term, whether one has fewer
/// documents than the fewest yet: "rare common" and "common rare" choose
/// alike, the first condition met once and passed over once. MC/DC of
/// `cut_rows`' turn to the number entries, whether they cut more: the rare
/// word's one block against them, and the common word's blocks, cut as
/// often as they are, kept.
#[test]
fn text_matches_is_cut_by_its_rarest_term() {
    let index = inserted(documents());
    let rare = index.cut_range(&matching("rare")).unwrap();
    assert_eq!(index.cut_range(&matching("rare common")).unwrap(), rare);
    assert_eq!(index.cut_range(&matching("common rare")).unwrap(), rare);
    assert_eq!(rare.0.first(), Some(&POSTING), "the rare word's blocks");
    let numbers = index.cut_range(&containing(r#""rare""#)).unwrap();
    assert!(index.rows_cut(&rare, 64).unwrap().len() < index.rows_cut(&numbers, 64).unwrap().len());
    assert_eq!(index.cut_rows(&matching("rare common"), 64), index.cut_rows(&containing(r#""rare""#), 64), "the number entries'");
    let common = index.cut_range(&matching("common")).unwrap();
    let (blocks, every) = (index.rows_cut(&common, 2).unwrap(), index.rows_cut(&numbers, 2).unwrap());
    assert_eq!(blocks.len(), every.len(), "each cut as often as asked");
    let rows: Vec<Vec<u8>> = blocks.iter().map(|row| row.to_be_bytes().to_vec()).collect();
    assert_eq!(index.cut_rows(&matching("common"), 2).unwrap(), rows, "the common word's blocks kept");
}

/// The nearest query of Rank of the column by `pattern`, best first, of
/// `statistics`.
fn ranking(pattern: &str, statistics: Option<Arc<dyn Statistics>>) -> NearestQuery {
    NearestQuery {
        function: ScalarRef(Arc::new(crate::fulltext::types::Rank)),
        column: 0,
        argument: 0,
        value: Value::Char(pattern.into()),
        descending: true,
        statistics,
        metric: None,
        approximate: None,
    }
}

/// Each candidate of `found`, its bound's bits and its row.
fn ranks(found: NeighbourEntries) -> Vec<(u64, RowId)> {
    found.map(|entry| entry.map(|(bound, _, row)| (bound.to_bits(), row)).unwrap()).collect()
}

/// Verifies: [DESIGN] RULES.md D1578, D1579. Rank's read is cut by row
/// into parts, each ranked best first of the statement's statistics
/// alone. Merged by rank and then row, the parts give the whole read's
/// candidates in its order, bit for bit, and a copy added in another
/// order, of those statistics, gives the same parts. A part past a cut of
/// the last row is empty, and a part not there or a query not of Rank is
/// not cut.
#[test]
fn rank_is_read_in_parts_by_row() {
    let index = inserted(documents());
    let against = inserted(documents().into_iter().rev().collect());
    let budget = MemoryBudget::new(usize::MAX);
    for pattern in [r#""common""#, r#""rare" | "kind3""#, r#""kind5" & "words""#] {
        let statistics = Some(index.snapshot().unwrap());
        let query = ranking(pattern, statistics);
        let whole = ranks(Arc::clone(&index).nearest(&query, &budget).unwrap().unwrap());
        let cuts = index.nearest_cuts(&query, 6).unwrap();
        assert!(!cuts.is_empty(), "{pattern} is cut");
        let mut merged = Vec::new();
        for n in 0..=cuts.len() {
            let part = ranks(Arc::clone(&index).nearest_part(&query, &budget, None, (&cuts, n)).unwrap().unwrap());
            let there = ranks(Arc::clone(&against).nearest_part(&query, &budget, None, (&cuts, n)).unwrap().unwrap());
            assert_eq!(part, there, "{pattern}: part {n} alike on a copy");
            merged.extend(part);
        }
        merged.sort_by(|a, b| f64::from_bits(a.0).total_cmp(&f64::from_bits(b.0)).then(a.1.cmp(&b.1)));
        assert_eq!(merged, whole, "{pattern}: the parts merged are the whole");
    }
    let query = ranking(r#""common""#, None);
    let last = [RowId::MAX.to_be_bytes().to_vec()];
    let past = ranks(Arc::clone(&index).nearest_part(&query, &budget, None, (&last, 1)).unwrap().unwrap());
    assert_eq!(past.len(), 0, "no row past the last");
    assert!(Arc::clone(&index).nearest_part(&query, &budget, None, (&last, 2)).unwrap().is_none(), "no part 2");
    let ascending = NearestQuery { descending: false, ..ranking(r#""common""#, None) };
    assert_eq!(index.nearest_cuts(&ascending, 6), None);
    assert!(Arc::clone(&index).nearest_part(&ascending, &budget, None, (&last, 0)).unwrap().is_none());
}

/// Verifies: [DESIGN] RULES.md D1578. A copy holding more documents, as a
/// member that applied the log past a statement's snapshot holds, ranks
/// each part of Rank's read by the statistics the statement read of the
/// first copy, carried to it, bit for bit as the first copy ranks it, of
/// the rows both hold. Of its own statistics it ranks them otherwise. A
/// pattern of a wildcard sends every term it expands to.
#[test]
fn a_copy_ahead_ranks_by_the_statistics_carried_to_it() {
    let index = inserted(documents());
    let mut more = documents();
    more.extend((ROWS..ROWS.saturating_add(600)).map(|row| (doc(&format!("common kind3 rare later{row}")), row)));
    let ahead = inserted(more);
    let budget = MemoryBudget::new(usize::MAX);
    let held = |found: NeighbourEntries| ranks(found).into_iter().filter(|(_, row)| *row < ROWS).collect::<Vec<_>>();
    for pattern in [r#""common""#, r#""rare" | "kind3""#, r#""kind%" & "words""#] {
        let value = Value::Char(pattern.into());
        let statement = index.snapshot().unwrap();
        let shipped = Arc::new(index.shipped(std::slice::from_ref(&value), &*statement).unwrap().expect("sent"));
        let query = ranking(pattern, Some(statement));
        let carried = ranking(pattern, Some(Frozen::of(ahead.snapshot().unwrap(), Arc::clone(&shipped))));
        let own = ranking(pattern, Some(ahead.snapshot().unwrap()));
        let cuts = index.nearest_cuts(&query, 6).unwrap();
        let mut differ = false;
        for n in 0..=cuts.len() {
            let here = held(Arc::clone(&index).nearest_part(&query, &budget, None, (&cuts, n)).unwrap().unwrap());
            let there = held(Arc::clone(&ahead).nearest_part(&carried, &budget, None, (&cuts, n)).unwrap().unwrap());
            assert_eq!(there, here, "{pattern}: part {n} of the statistics carried");
            let by_own = held(Arc::clone(&ahead).nearest_part(&own, &budget, None, (&cuts, n)).unwrap().unwrap());
            differ |= by_own != here;
        }
        assert!(differ, "{pattern}: the copy's own statistics rank otherwise");
    }
    let wildcard = index.shipped(&[Value::Char(r#""kind%""#.into())], &*index.snapshot().unwrap()).unwrap().expect("sent");
    let kinds: Vec<String> = (0_u32..11).map(|k| format!("kind{k}")).collect();
    assert!(kinds.iter().all(|kind| wildcard.terms.get(kind).is_some_and(|t| t.documents > 0)), "{:?}", wildcard.terms.keys());
}

/// Verifies: [DESIGN] RULES.md D1578, D1577. A row of several documents,
/// versions of it holding other texts, next to a cut is in one part
/// whole, the cut at the row itself or at the row before, so no row is
/// in two parts and every one of its documents is in its part.
#[test]
fn a_rows_documents_are_never_cut_apart() {
    let mut entries = documents();
    for text in ["common first version", "common second version", "common third version"] {
        entries.push((doc(text), 1_500));
    }
    let index = dynamic(&inserted(entries));
    for cut in [1_499_u64, 1_500] {
        let cuts = [cut.to_be_bytes().to_vec()];
        for probe in [Probe::All, matching("common"), containing(r#""common""#)] {
            let parts: Vec<Vec<(RowId, String)>> = Arc::clone(&index).ranges_at(&probe, &cuts).unwrap().into_iter().map(sorted).collect();
            let holding: Vec<usize> = parts.iter().map(|part| part.iter().filter(|(row, _)| *row == 1_500).count()).collect();
            assert_eq!(holding.iter().sum::<usize>(), 4, "{probe:?} at {cut}: the row's four documents");
            assert_eq!(holding.iter().filter(|n| **n > 0).count(), 1, "{probe:?} at {cut}: in one part");
            assert_eq!(holding[usize::from(cut == 1_499)], 4, "{probe:?} at {cut}: in the part up to its cut");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1570, D1578. A populated full-text index
/// cuts a probe of each kind exactly when its method says before the read
/// that it does, every document and its calls alone.
#[test]
fn a_full_text_index_cuts_each_kind_of_probe_as_its_method_says() {
    let index = dynamic(&inserted(documents()));
    let calls = vec![matching("common"), containing(r#""common" & "kind4""#)];
    let probes = crate::index::cut_check::every_kind(&Value::Char("common".into()), calls);
    assert_eq!(crate::index::cut_check::agrees(&index, FULLTEXT_METHOD, &probes), 3, "every document and two calls");
}
