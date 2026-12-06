//! Unit tests of a statement's ranking statistics as a part carries them:
//! written and read back, refused where malformed, and weighed by on a
//! member in place of its own (RULES.md D1578, R-TEST-1, R-TEST-2).

use super::*;
use crate::error::{Code, SqlState};
use crate::fulltext::rank::BM25;

/// Statistics of a collection of `documents`, each term of `documents`
/// documents, ranked by `ranking`, of no stop words and `language`.
struct Fixed {
    documents: u64,
    ranking: &'static str,
    language: Option<Language>,
}

impl Statistics for Fixed {
    fn corpus(&self) -> Corpus {
        Corpus { documents: self.documents, average_length: 4.5_f64, k1: 1.2_f64, b: 0.75_f64 }
    }
    fn ranking(&self) -> &str {
        self.ranking
    }
    fn term(&self, term: &str) -> Result<TermStats> {
        let most = u32::try_from(term.len()).unwrap_or(u32::MAX);
        Ok(TermStats { documents: self.documents, most })
    }
    fn stop_words(&self) -> StopWords {
        StopWords::None
    }
    fn most_term(&self) -> usize {
        7
    }
    fn language(&self) -> Option<Language> {
        self.language
    }
}

/// The statistics of BM25 of 40 documents, of `language`.
fn fixed(language: Option<Language>) -> Fixed {
    Fixed { documents: 40, ranking: BM25, language }
}

/// The statistics `fixed` gives of `terms`, sent.
fn shipped(terms: &[&str]) -> Shipped {
    Shipped::of(&fixed(None), terms.iter().map(|t| (*t).to_owned())).unwrap().expect("sent")
}

/// The bytes of `shipped`.
fn bytes(shipped: &Shipped) -> Vec<u8> {
    let mut out = Vec::new();
    shipped.put(&mut out);
    out
}

/// `bytes` read as received, wholly.
fn read(bytes: &[u8]) -> Result<Shipped> {
    let mut r = Reader::received(bytes, "fragment of a query");
    let read = Shipped::read(&mut r)?;
    r.finish()?;
    Ok(read)
}

/// Asserts `bytes` are refused as malformed, SQLCODE -919.
fn refused(bytes: &[u8], why: &str) {
    let e = read(bytes).err().unwrap_or_else(|| panic!("{why}: refused"));
    assert_eq!((e.code, e.sqlstate()), (Code::Connection, SqlState::CONNECTION_FAILURE), "{why}: {e:?}");
}

/// Verifies: [DESIGN] RULES.md D1578. The statistics of each term sent are
/// those read, with the totals, the ranking's options and its name, and
/// they are read back as written: none, one and several terms, a term
/// sent twice once. Every byte cut short, or one more, is refused.
#[test]
fn statistics_sent_are_read_back() {
    for terms in [&[][..], &["amber"][..], &["birch", "amber", "cedar", "amber"][..]] {
        let sent = shipped(terms);
        assert_eq!(sent.corpus, fixed(None).corpus());
        assert_eq!(sent.ranking, BM25);
        let mut wanted: Vec<&str> = terms.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        assert_eq!(sent.terms.keys().map(String::as_str).collect::<Vec<_>>(), wanted);
        assert_eq!(sent.terms.get("amber").copied(), terms.contains(&"amber").then_some(TermStats { documents: 40, most: 5 }));
        let written = bytes(&sent);
        assert_eq!(read(&written).unwrap(), sent, "{terms:?}");
        for end in 0..written.len() {
            refused(&written[..end], "cut short");
        }
        let mut longer = written.clone();
        longer.push(0);
        refused(&longer, "a byte past the end");
    }
}

/// Verifies: [DESIGN] RULES.md D1578, D1519 (MC/DC). A ranking a plug-in
/// registered, which a member may not hold, is not sent, nor are more
/// than `MOST_TERMS` terms. `MOST_TERMS` terms are, BM25's, so the ranking
/// alone and the count alone decide.
#[test]
fn a_ranking_not_built_in_or_too_many_terms_are_not_sent() {
    let plug_in = Fixed { documents: 3, ranking: "OWN_RANKING", language: None };
    assert_eq!(Shipped::of(&plug_in, ["amber".to_owned()]).unwrap(), None, "a plug-in's ranking");
    let many = |n: usize| (0..n).map(|i| format!("term{i:05}"));
    let most = Shipped::of(&fixed(None), many(MOST_TERMS)).unwrap().expect("as many as may be sent");
    assert_eq!(most.terms.len(), MOST_TERMS);
    assert_eq!(read(&bytes(&most)).unwrap().terms.len(), MOST_TERMS, "as many read back");
    assert_eq!(Shipped::of(&fixed(None), many(MOST_TERMS.saturating_add(1))).unwrap(), None, "one more");
    let doubled = many(MOST_TERMS).chain(many(1));
    assert!(Shipped::of(&fixed(None), doubled).unwrap().is_some(), "a term sent twice counts once");
}

/// The bytes of statistics of `count` terms, `terms` written, the totals'
/// weights `weights` and the ranking `ranking`.
fn written(weights: [f64; 3], ranking: &str, (count, terms): (u32, &[&str])) -> Vec<u8> {
    let mut out = Vec::new();
    out.put_u64(40);
    for weight in weights {
        out.put_u64(weight.to_bits());
    }
    out.put_str(ranking);
    out.put_u32(count);
    for term in terms {
        out.put_str(term);
        out.put_u64(3);
        out.put_u32(2);
    }
    out
}

/// Verifies: [DESIGN] RULES.md D1578, D1519 (MC/DC). Statistics malformed
/// are refused, SQLCODE -919, so the member declines the part: each of
/// the three weights alone not finite, or negative; a ranking not built
/// in; more than `MOST_TERMS` terms; a term not past the one before it,
/// equal or less. Weights of 0, BM25 in any case, `MOST_TERMS` counted
/// and terms ascending are read.
#[test]
fn malformed_statistics_are_refused() {
    let fine = [4.5_f64, 1.2_f64, 0.75_f64];
    assert!(read(&written([0.0_f64; 3], "bm25", (2, &["a", "b"]))).is_ok(), "weights of 0, the ranking's name in any case");
    for at in 0..3 {
        for bad in [f64::NAN, f64::INFINITY, -0.5_f64] {
            let mut weights = fine;
            if let Some(weight) = weights.get_mut(at) {
                *weight = bad;
            }
            refused(&written(weights, BM25, (0, &[])), &format!("weight {at} of {bad}"));
        }
    }
    refused(&written(fine, "OWN_RANKING", (0, &[])), "a ranking not built in");
    let count = u32::try_from(MOST_TERMS).unwrap();
    refused(&written(fine, BM25, (count.saturating_add(1), &[])), "more terms than may be sent");
    let past = read(&written(fine, BM25, (count, &[]))).expect_err("cut short");
    assert!(!past.msg.contains("more than"), "as many as may be sent are counted: {past:?}");
    refused(&written(fine, BM25, (2, &["b", "b"])), "a term twice");
    refused(&written(fine, BM25, (2, &["b", "a"])), "terms descending");
}

/// Verifies: [DESIGN] RULES.md D1578. A member weighs by the totals, the
/// ranking and the terms sent, a term not sent of no document, and reads
/// by its own index's stop words, length of a term and language, which
/// its definition gives alike on every member.
#[test]
fn a_member_weighs_by_the_statistics_sent() {
    let own: Arc<dyn Statistics> = Arc::new(Fixed { documents: 900, ranking: BM25, language: Some(Language::English) });
    let sent = Shipped { corpus: fixed(None).corpus(), ranking: BM25.to_owned(), terms: shipped(&["amber"]).terms };
    let frozen = Frozen::of(Arc::clone(&own), Arc::new(sent));
    assert_eq!(frozen.corpus(), fixed(None).corpus(), "the totals sent");
    assert_eq!(frozen.ranking(), BM25);
    assert_eq!(frozen.term("amber").unwrap(), TermStats { documents: 40, most: 5 }, "a term sent");
    assert_eq!(frozen.term("birch").unwrap(), TermStats { documents: 0, most: 0 }, "a term not sent");
    assert_eq!(frozen.stop_words(), StopWords::None);
    assert_eq!(frozen.most_term(), 7);
    assert_eq!(frozen.language(), Some(Language::English), "the member's own language");
}

/// Verifies: [DESIGN] RULES.md D3931. A term of the longest takes
/// `MOST_TERM_ENTRY` bytes as sent, and `MOST_TERMS` of them fit
/// `WORK_FLOOR` while one more would not, so a part's statistics of one
/// index never hold more than anything apart from an operator holds.
#[test]
fn the_most_terms_of_the_longest_fit_the_work_floor() {
    let longest = "w".repeat(MOST_TERM_BYTES);
    let none = bytes(&Shipped::of(&fixed(None), std::iter::empty()).unwrap().unwrap()).len();
    let one = bytes(&Shipped::of(&fixed(None), [longest]).unwrap().unwrap()).len();
    assert_eq!(one.saturating_sub(none), MOST_TERM_ENTRY);
    assert!(MOST_TERMS.saturating_mul(MOST_TERM_ENTRY) <= WORK_FLOOR);
    assert!(MOST_TERMS.saturating_add(1).saturating_mul(MOST_TERM_ENTRY) > WORK_FLOOR);
}
