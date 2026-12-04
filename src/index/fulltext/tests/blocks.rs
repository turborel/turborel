//! Unit tests of a term's blocks of postings. They cover their encoding, splits,
//! removals, cursors and their skips, and writers of one term at once
//! (RULES.md R-TEST-1, R-TEST-2).

use std::sync::atomic::Ordering;
use std::thread;

use super::*;
use crate::index::fulltext::block::{self, Builder, MOST_BLOCK_DOCUMENTS, Places, Posting, fits};
use crate::index::fulltext::cursor::{Cursor, Docs, intersect};
use crate::index::fulltext::keys::DocNo;
use crate::index::fulltext::numbers::{MOST_ROW, MOST_SEQUENCE, first_of, row_of};
use crate::index::searched;

/// The number of the document of `row` at `sequence`, both within what
/// the index numbers.
fn numbered(row: RowId, sequence: u64) -> DocNo {
    numbers::numbered(row, sequence).unwrap()
}

/// The blocks of `term` in `index`, each one's first number and postings.
fn blocks(index: &FullTextIndex, term: &[u8]) -> Vec<(DocNo, Vec<Posting>)> {
    let (lower, upper) = keys::block_range(term);
    let found = index.tree.scan(Bound::Included(&lower), Bound::Excluded(&upper), Direction::Forward);
    found
        .map(|entry| {
            let (key, value) = entry.unwrap();
            let first = keys::block_docno(&key, term).unwrap();
            (first, block::decode(first, &value).unwrap())
        })
        .collect()
}

/// The rows of the document numbers of `term`'s blocks, checking that
/// each block holds some, at most `MOST_BLOCK_DOCUMENTS`, from its key on,
/// within its room, and that the numbers rise across blocks.
fn numbers(index: &FullTextIndex, term: &[u8]) -> Vec<RowId> {
    let mut all: Vec<DocNo> = Vec::new();
    for (first, postings) in blocks(index, term) {
        assert!(!postings.is_empty() && postings.len() <= MOST_BLOCK_DOCUMENTS, "{} documents", postings.len());
        assert!(fits(first, &postings, index.room(term)));
        assert!(postings[0].docno >= first);
        assert!(all.last().is_none_or(|last| *last < first), "blocks overlap at {first}");
        all.extend(postings.iter().map(|p| p.docno));
    }
    assert!(all.is_sorted_by(|a, b| a < b));
    all.into_iter().map(row_of).collect()
}

/// The rows of the first numbers of `term`'s blocks.
fn firsts(index: &FullTextIndex, term: &[u8]) -> Vec<RowId> {
    blocks(index, term).iter().map(|(first, _)| row_of(*first)).collect()
}

/// Inserts a document holding "apple" and a word of its own in each row
/// of `rows`.
fn apples(index: &FullTextIndex, rows: impl Iterator<Item = RowId>) {
    for row in rows {
        index.insert(apple(row), row).unwrap();
    }
}

/// The document of row `row` that `apples` inserts.
fn apple(row: RowId) -> Key {
    doc(&format!("apple filler{row}"))
}

/// Verifies: [DESIGN] RULES.md D86, a block's encoding: numbers kept as
/// differences, from the key on, gaps of any size; frequencies of any
/// size; places kept in the block or flagged as past it; read back alike,
/// the numbers alone too, of rows and sequences at their extremes. A block built a posting at a time takes those
/// that fit as encoding them says; a cut block is refused.
#[test]
fn a_block_reads_back_what_it_holds() {
    let postings = vec![
        Posting { docno: numbered(7, 0), frequency: 3, places: Places::Inline(vec![1, 0, 0, 0, 4, 1, 0, 6]) },
        Posting { docno: numbered(7, 2), frequency: 100_000, places: Places::Overflow },
        Posting { docno: numbered(8, 0), frequency: 4, places: Places::Overflow },
        Posting { docno: numbered(1 << 40_i32, 0), frequency: 1, places: Places::Inline(vec![9, 1, 1, 0]) },
        Posting { docno: numbered((1 << 40_i32) + 300, MOST_SEQUENCE), frequency: 2, places: Places::Inline(Vec::new()) },
        Posting { docno: numbered(MOST_ROW, MOST_SEQUENCE.saturating_sub(1)), frequency: 5, places: Places::Inline(Vec::new()) },
    ];
    let first = first_of(5);
    let value = block::encode(first, &postings);
    assert_eq!(block::decode(first, &value).unwrap(), postings);
    assert_eq!(block::frequencies(first, &value).unwrap().0, postings.iter().map(|p| p.docno).collect::<Vec<_>>());
    assert_eq!(block::decode(first, &value[..value.len() - 1]).unwrap_err().code, Code::Corrupt);
    let whole = block::encode(0, &postings);
    assert_eq!(block::decode(0, &whole).unwrap(), postings, "a difference of every row");
    for room in [10, 20, 30, 40, 60, 1_000] {
        let mut builder = Builder::new(first);
        let taken = postings.iter().take_while(|p| builder.add((*p).clone(), room).is_none()).count();
        let most = (0..=postings.len()).rev().find(|n| fits(first, &postings[..*n], room)).unwrap();
        assert_eq!(taken, most, "room {room}");
        assert_eq!(block::encode(first, &builder.postings), block::encode(first, &postings[..taken]));
    }
}

/// Verifies: [DESIGN] RULES.md D86, splits: a term's documents fill
/// blocks of `MOST_BLOCK_DOCUMENTS`, each new one keyed by its first
/// number; documents of many places fill blocks by bytes first, each
/// within an entry's room, their places kept in the block and read back.
#[test]
fn blocks_split_at_their_count_and_their_bytes() {
    let index = index();
    apples(&index, 0..300);
    let split: Vec<(RowId, usize)> = blocks(&index, b"apple").iter().map(|(first, p)| (row_of(*first), p.len())).collect();
    assert_eq!(split, [(0, 128), (128, 128), (256, 44)]);
    assert_eq!(numbers(&index, b"apple"), (0..300).collect::<Vec<RowId>>());
    let wide = super::index();
    let each = wide.room(b"pear").checked_div(40).unwrap();
    let text = "pear ".repeat(each);
    for row in 0..60 {
        wide.insert(doc(&format!("{text}row{row}")), row).unwrap();
    }
    let found = blocks(&wide, b"pear");
    assert!(found.len() > 4 && found.iter().all(|(_, p)| p.len() < 20), "{} blocks", found.len());
    assert!(found.iter().flat_map(|(_, p)| p).all(|p| matches!(p.places, Places::Inline(_))));
    assert_eq!(numbers(&wide, b"pear").len(), 60);
    let (frequency, places) = wide.postings("pear", &doc(&format!("{text}row33")), 33).unwrap().unwrap();
    assert_eq!(usize::try_from(frequency).unwrap(), each);
    assert!(places.iter().map(|p| p.ordinal).eq(1..=u32::try_from(each).unwrap()));
}

/// Verifies: [DESIGN] RULES.md D86, removals: a document taken from the
/// first, the middle or the last of its block leaves the others, the
/// block keeping its key; a block emptied is deleted; searches find what
/// is left.
#[test]
fn removals_keep_blocks_and_delete_the_emptied() {
    let index = index();
    apples(&index, 0..300);
    for row in [0, 200, 299] {
        index.remove(&apple(row), row).unwrap();
    }
    let left: Vec<RowId> = (1..300).filter(|n| ![200, 299].contains(n)).collect();
    assert_eq!(numbers(&index, b"apple"), left);
    assert_eq!(firsts(&index, b"apple"), [0, 128, 256]);
    for row in (256..299).chain(1..128) {
        index.remove(&apple(row), row).unwrap();
    }
    assert_eq!(firsts(&index, b"apple"), [128]);
    let want: Vec<RowId> = (128..256).filter(|n| *n != 200).collect();
    assert_eq!(numbers(&index, b"apple"), want);
    let probe = Probe::Predicate {
        predicate: Box::new(Predicate {
            function: crate::functions::ScalarRef(Arc::new(crate::fulltext::matches::TextMatches)),
            column: 0,
            argument: Some(0),
        }),
        value: Value::Char("apple".into()),
    };
    let mut rows: Vec<RowId> = searched(&index, &probe).unwrap().into_iter().map(|(_, row)| row).collect();
    rows.sort_unstable();
    assert_eq!(rows, want);
}

/// Verifies: [DESIGN] RULES.md D86, a cursor: `advance_to` gives the
/// first number at or past its target, across many blocks, near or far,
/// none past the last; several cursors intersect to the numbers all hold.
#[test]
fn cursors_advance_across_blocks() {
    let index = index();
    for row in 0..2_000_u64 {
        let text = format!("{} {}", if row % 3 == 0 { "third" } else { "rest" }, if row % 5 == 0 { "fifth" } else { "other" });
        index.insert(doc(&text), row).unwrap();
    }
    let mut cursor = Cursor::new(&index, b"third".to_vec());
    for (target, want) in [(0, Some(0)), (1, Some(3)), (3, Some(3)), (500, Some(501)), (502, Some(504)), (1_998, Some(1_998))] {
        assert_eq!(cursor.advance_to(first_of(target)).unwrap(), want.map(first_of), "to {target}");
    }
    assert_eq!(cursor.advance_to(numbered(1_998, 1)).unwrap(), None, "past the last row's document");
    let mut far = Cursor::new(&index, b"third".to_vec());
    assert_eq!(far.advance_to(first_of(1_500)).unwrap(), Some(first_of(1_500)));
    let both = intersect(vec![Cursor::new(&index, b"third".to_vec()), Cursor::new(&index, b"fifth".to_vec())], (0, DocNo::MAX));
    let found: Vec<RowId> = both.map(|docno| row_of(docno.unwrap())).collect();
    assert_eq!(found, (0..2_000).step_by(15).collect::<Vec<RowId>>());
    let within =
        intersect(vec![Cursor::new(&index, b"third".to_vec()), Cursor::new(&index, b"fifth".to_vec())], (first_of(30), first_of(90)));
    let inside: Vec<RowId> = within.map(|docno| row_of(docno.unwrap())).collect();
    assert_eq!(inside, [30, 45, 60, 75, 90], "from the first to the last, both included");
}

/// Verifies: [DESIGN] RULES.md D86, skipping: a rare word and a common
/// one intersect by decoding the common word's blocks that may hold the
/// rare word's documents, far fewer than all of them.
#[test]
fn a_rare_word_skips_the_common_ones_blocks() {
    let index = index();
    for row in 0..20_000_u64 {
        index.insert(doc(if row % 2_000 == 7 { "common rare" } else { "common" }), row).unwrap();
    }
    let common = blocks(&index, b"common").len();
    assert!(common > 150, "{common} blocks");
    index.blocks_read.store(0, Ordering::Relaxed);
    let both = intersect(vec![Cursor::new(&index, b"common".to_vec()), Cursor::new(&index, b"rare".to_vec())], (0, DocNo::MAX));
    let found: Vec<RowId> = both.map(|docno| row_of(docno.unwrap())).collect();
    assert_eq!(found, (7..20_000).step_by(2_000).collect::<Vec<RowId>>());
    let read = index.blocks_read.load(Ordering::Relaxed);
    assert!(read <= 25, "{read} blocks decoded of {common}");
}

/// Writers of one term at once.
const WRITERS: u64 = 8;
/// The documents each writes.
const EACH: u64 = 300;

/// Inserts, or removes, writer `t`'s documents of the shared word.
fn sharing(index: Arc<FullTextIndex>, t: u64, remove: bool) -> impl FnOnce() + Send {
    move || {
        let first = t.checked_mul(1_000).unwrap();
        for row in first..first.checked_add(EACH).unwrap() {
            let key = doc(&format!("shared word{row}"));
            if remove {
                index.remove(&key, row).unwrap();
            } else {
                index.insert(key, row).unwrap();
            }
        }
    }
}

/// Verifies: [DESIGN] RULES.md D86, term stripes: eight threads inserting
/// documents of one term at once, their rows numbered in one order and
/// posted in another, leave its blocks whole: each document once, in row
/// order, each block within its count and room; then removed at
/// once, they leave none.
#[test]
fn writers_of_one_term_keep_its_blocks_whole() {
    let index = index();
    let run = |remove: bool| {
        let handles: Vec<_> = (0..WRITERS).map(|t| thread::spawn(sharing(Arc::clone(&index), t, remove))).collect();
        for handle in handles {
            handle.join().unwrap();
        }
    };
    run(false);
    let all = WRITERS * EACH;
    let rows: Vec<RowId> = (0..WRITERS).flat_map(|t| t * 1_000..t * 1_000 + EACH).collect();
    assert_eq!(numbers(&index, b"shared"), rows);
    assert_eq!(index.statistics("shared").unwrap().documents, all);
    run(true);
    assert_eq!(blocks(&index, b"shared"), Vec::new());
    assert_eq!(left(&index), Vec::new());
}

/// A posting of document `docno` with `bytes` bytes of places.
fn put(docno: u64, bytes: usize) -> Posting {
    Posting { docno, frequency: 1, places: Places::Inline(vec![7; bytes]) }
}

/// Verifies: [DESIGN] RULES.md D1568. Postings put as one run leave the
/// blocks they leave put one by one in turn, whether past the term's last
/// block, filling and splitting it many times, or out of that order, put
/// again or into a block before the last.
///
/// MC/DC of the decision to hold a posting in the last block, the term
/// having one held and its number passing the last held. A first posting
/// of a term with none held, a posting past the last, and one at or before
/// it are the pairs.
#[test]
fn postings_put_as_a_run_leave_the_blocks_of_each_in_turn() {
    let term = b"apple".as_slice();
    let mut run: Vec<Posting> = (10..400).map(|n| put(n * 3, usize::try_from(n % 7).unwrap() * 40)).collect();
    run.extend([put(30, 5), put(31, 9), put(1197, 2), put(5, 1)]);
    run.extend((400..700).map(|n| put(n * 3, 3)));
    let alone = index();
    for posting in run.clone() {
        alone.put_posting(term, posting).unwrap();
    }
    let many = index();
    many.put_postings(term, run.clone()).unwrap();
    assert_eq!(blocks(&many, term), blocks(&alone, term));
    assert!(blocks(&many, term).len() > 3, "it split many times");
    numbers(&many, term);
    let more: Vec<Posting> = (700..760).map(|n| put(n * 3, 11)).collect();
    for posting in more.clone() {
        alone.put_posting(term, posting).unwrap();
    }
    many.put_postings(term, more).unwrap();
    assert_eq!(blocks(&many, term), blocks(&alone, term), "a run onto blocks there");
}

/// Verifies: [DESIGN] RULES.md D2902, D86. A block is read in place, each
/// posting's places borrowed from its bytes, and written again from them
/// as it was. Postings put in scattered order, into the middle of full
/// blocks, leave every block within its count and its room, each posting
/// read back as put.
/// Regression test (R-TEST-7). A posting put in a block decoded every
/// posting of it into one of its own and encoded the block twice, so
/// documents numbered by their rows out of order cost more as the index
/// grew.
#[test]
fn a_block_is_rewritten_from_its_bytes_in_place() {
    let postings: Vec<Posting> = (0..40).map(|n| if n % 5 == 0 { overflowed(n * 2) } else { put(n * 2, 9) }).collect();
    let value = block::encode(4, &postings);
    let read = block::seen(4, &value).unwrap();
    let within = value.as_ptr_range();
    assert!(read.iter().filter(|p| !p.overflow).all(|p| within.contains(&p.places.as_ptr())), "borrowed");
    assert_eq!(block::encoded(4, read.iter().copied()), value, "written as it was");
    assert_eq!(read.into_iter().map(block::Seen::owned).collect::<Vec<_>>(), postings);
    let term = b"apple".as_slice();
    let index = index();
    let wide = index.room(term).checked_div(9).unwrap();
    let mut put_in = Vec::new();
    for n in 0..600_u64 {
        let docno = (n * 7_919) % 600 + 1;
        let bytes = if n % 3 == 0 { wide } else { usize::try_from(n % 13).unwrap() };
        index.put_posting(term, put(docno, bytes)).unwrap();
        put_in.push(put(docno, bytes));
    }
    put_in.sort_by_key(|p| p.docno);
    let rows = numbers(&index, term);
    assert_eq!(rows.len(), 600, "each put once, every block within its count and room");
    let found: Vec<Posting> = blocks(&index, term).into_iter().flat_map(|(_, p)| p).collect();
    assert_eq!(found, put_in);
}

/// A posting of `docno` whose places are kept past its block.
fn overflowed(docno: u64) -> Posting {
    Posting { docno, frequency: 2, places: Places::Overflow }
}
