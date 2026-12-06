//! A part ranking by a full-text index in bytes, with the statistics its
//! statement read (RULES.md D1578, D1519, R-TEST-1, R-TEST-2). Rank's
//! nearest read and its calls go with them, a call whose terms are not
//! known here keeps the part home, and bytes of statistics a member cannot
//! weigh by are refused. A member runs the part by them, not its own.

use std::sync::Arc;

use super::{decode, encode, found, name, planned};
use crate::bytes::Put;
use crate::db::{Database, Session};
use crate::error::{Code, SqlState};
use crate::exec::{Db, Runner, Subqueries};
use crate::fulltext::rank::{BM25, Corpus};
use crate::fulltext::shipped::Shipped;
use crate::logical::{Expr, Slot};
use crate::physical::Plan;
use crate::txn::NO_TRANSACTION;
use crate::value::{DataType, Value};

/// The query whose nearest read ranks F's rows by FB.
const RANKED: &str = r#"SELECT K, RANK(B, '"grove2" | "grove5"') AS R FROM F ORDER BY R DESC NULLS LAST FETCH FIRST 3 ROWS ONLY"#;

/// Schema A's table F of 400 rows of text and its full-text index FB.
fn database() -> (Database, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE F (K INTEGER NOT NULL, B VARCHAR(100), G INTEGER)").unwrap();
    let a = db.session("A");
    let values: Vec<String> = (0_u32..400).map(|k| format!("({k}, 'row{k} grove{} birch', {})", k % 7, k % 3)).collect();
    a.run(&format!("INSERT INTO F VALUES {}", values.join(", "))).unwrap();
    a.commit().unwrap();
    a.run("CREATE INDEX FB ON F (B) USING fulltext").unwrap();
    a.commit().unwrap();
    (db, a)
}

/// The nearest read of `RANKED`, the state it was planned in, its index
/// and its measure, a call of Rank.
fn ranked(a: &Session) -> (Db, Plan, String, Expr) {
    let (db, plan) = planned(a, RANKED);
    let nearest = found(&plan, &|p| matches!(p, Plan::Nearest(_))).expect("a nearest read");
    let Plan::Nearest(read) = &nearest else { panic!("found a nearest read") };
    let (index, measure) = (read.index.clone(), read.measure.clone());
    (db, nearest, index, measure)
}

/// The call `measure` makes, its pattern `pattern` and its index's name
/// as given, or none.
fn call(measure: &Expr, pattern: Expr, index: bool) -> Expr {
    let Expr::Call(f, args) = measure else { panic!("a call of Rank") };
    let mut args: Vec<Expr> = args.iter().take(1).cloned().chain([pattern]).collect();
    if index {
        args.extend(measure_extras(measure));
    }
    Expr::Call(f.clone(), args)
}

/// The pattern `measure`, a call of Rank, is given.
fn pattern_of(measure: &Expr) -> Value {
    let Expr::Call(_, args) = measure else { panic!("a call of Rank") };
    let Some(Expr::Const(pattern)) = args.get(1) else { panic!("a constant pattern") };
    pattern.clone()
}

/// The arguments of `measure` past its document and pattern.
fn measure_extras(measure: &Expr) -> Vec<Expr> {
    let Expr::Call(_, args) = measure else { return Vec::new() };
    args.iter().skip(2).cloned().collect()
}

/// A projection of `exprs` over F's scan.
fn projected(exprs: Vec<Expr>) -> Plan {
    let columns = vec![0, 1, 2];
    let input = Plan::SeqScan {
        watch: crate::physical::Watch::default(),
        table: name("F"),
        columns,
        rows: 400,
        cost: 1.5_f64,
        order: Vec::new(),
        backward: false,
        most: None,
        located: false,
    };
    Plan::Project { exprs, detail: "ranked".into(), input: Box::new(input) }
}

/// Verifies: [DESIGN] RULES.md D1578. Rank's nearest read goes, with the
/// statistics its statement reads of its index: the totals of every
/// document and those of each term its pattern expands to, as the index
/// gives them, and its plan is read back as written.
#[test]
fn ranks_read_goes_with_its_statistics() {
    let (_db, a) = database();
    let (st, nearest, index, measure) = ranked(&a);
    let bytes = encode(&nearest, &st, &[]).expect("Rank's read goes");
    let part = decode(&bytes, &st).unwrap();
    // Its order of cuts is not sent, as the member cuts where it is told.
    let Plan::Nearest(mut sent_read) = nearest.clone() else { panic!("a nearest read") };
    sent_read.cut = None;
    assert_eq!(format!("{:?}", part.plan), format!("{:?}", Plan::Nearest(sent_read)));
    let sent = part.shipped.get(&index).expect("its index's statistics");
    assert_eq!(part.shipped.len(), 1);
    assert_eq!(sent.corpus.documents, 400);
    assert_eq!(sent.ranking, BM25);
    for term in ["grove2", "grove5"] {
        assert!(sent.terms.get(term).is_some_and(|t| t.documents > 50), "{term}: {:?}", sent.terms);
    }
    let statement = st.ranking_statistics(&index).unwrap().expect("the statement's");
    let read = Arc::clone(st.index_of(&index).unwrap()).ranked().unwrap().shipped_statistics(&[pattern_of(&measure)], &*statement).unwrap();
    assert_eq!(read.as_ref(), Some(&**sent), "the statement's own");
}

/// Verifies: [DESIGN] RULES.md D1578, D1509 (MC/DC). A call of Rank by
/// an index goes, its statistics with it, of a constant pattern or a `?`
/// given one, and a call naming no index goes with none. A pattern of a
/// column, whose terms are not known here, keeps the part home, and so
/// does a `?` given no value, each changing only the pattern.
#[test]
fn a_call_of_rank_goes_only_where_its_terms_are_known() {
    let (_db, a) = database();
    let (st, _, index, measure) = ranked(&a);
    let pattern = Value::Char(r#""grove2""#.into());
    let sent = |db: &Db, e: Expr| encode(&projected(vec![e]), db, &[]).map(|bytes| decode(&bytes, db).unwrap().shipped);
    let constant = sent(&st, call(&measure, Expr::Const(pattern.clone()), true)).expect("a constant pattern goes");
    assert!(constant.get(&index).is_some_and(|s| s.terms.contains_key("grove2")), "{constant:?}");
    assert!(sent(&st, call(&measure, Expr::Const(pattern.clone()), false)).expect("of no index").is_empty());
    assert!(sent(&st, call(&measure, Expr::Column(1), true)).is_none(), "a pattern of a column");
    let slot = Expr::Dynamic(Slot { index: 0, data_type: DataType::varying(20), at: 0 });
    let slotted = Db::slotted(st.state(), Arc::from(vec![pattern]));
    let given = sent(&slotted, call(&measure, slot.clone(), true)).expect("a ? given a pattern");
    assert_eq!(given.get(&index), constant.get(&index), "as the constant");
    assert!(sent(&st, call(&measure, slot, true)).is_none(), "a ? given no value");
}

/// The bytes of statistics of no term.
fn statistics() -> Vec<u8> {
    let corpus = Corpus { documents: 4, average_length: 2.0_f64, k1: 1.2_f64, b: 0.75_f64 };
    let mut out = Vec::new();
    Shipped { corpus, ranking: BM25.to_owned(), terms: std::collections::BTreeMap::new() }.put(&mut out);
    out
}

/// Verifies: [DESIGN] RULES.md D1578, D1519 (MC/DC). A member refuses a
/// part whose statistics it cannot weigh by, so it declines it and the
/// asking node reads it: those of an index it does not hold (SQLCODE
/// -910), of more indexes than a part ranks by, of an index named twice
/// or out of order, or malformed (SQLCODE -919). Those of one index it
/// holds are read, and the most indexes counted.
#[test]
fn statistics_a_member_cannot_weigh_by_are_refused() {
    let (_db, a) = database();
    let (st, _, index, _) = ranked(&a);
    let mut head = encode(&projected(vec![Expr::Column(0)]), &st, &[]).unwrap();
    assert_eq!(head.split_off(head.len().saturating_sub(4)), 0_u32.to_be_bytes(), "no index ranked by");
    let part = |entries: &[(&str, Vec<u8>)], count: u32| {
        let mut bytes = head.clone();
        bytes.put_u32(count);
        for (name, statistics) in entries {
            bytes.put_str(name);
            bytes.extend_from_slice(statistics);
        }
        decode(&bytes, &st)
    };
    let one = part(&[(index.as_str(), statistics())], 1).unwrap();
    assert_eq!(one.shipped.get(&index).map(|s| s.corpus.documents), Some(4));
    let own = Arc::clone(st.index_of(&index).unwrap()).ranked().unwrap().ranking_statistics().unwrap();
    let run = one.db(st.state()).as_shipped(&index, own).expect("statistics");
    assert_eq!(run.corpus().documents, 4, "the member runs the part by those carried");
    let unheld = part(&[("NOT_AN_INDEX", statistics())], 1).err().unwrap_or_else(|| panic!("an index not held"));
    assert_eq!(unheld.code, Code::Api, "{unheld:?}");
    let malformed = |refused: Option<crate::error::SqlError>, why: &str| {
        let e = refused.unwrap_or_else(|| panic!("{why}: refused"));
        assert_eq!((e.code, e.sqlstate()), (Code::Connection, SqlState::CONNECTION_FAILURE), "{why}: {e:?}");
    };
    let most = u32::try_from(crate::spread::fragment::MOST_RANKED).unwrap();
    let filled = crate::spread::fragment::MOST_RANKED.saturating_mul(crate::spill::WORK_FLOOR);
    assert_eq!(filled, crate::spill::DEFAULT_WORK_MEMORY, "the most statistics fill the default work area (D3931)");
    malformed(part(&[], most.saturating_add(1)).err(), "more indexes than a part ranks by");
    let counted = part(&[], most).err().unwrap_or_else(|| panic!("cut short"));
    assert!(!counted.msg.contains("more than"), "as many as a part ranks by are counted: {counted:?}");
    malformed(part(&[(index.as_str(), statistics()), (index.as_str(), statistics())], 2).err(), "an index twice");
    let mut wrong = statistics();
    wrong.truncate(8);
    wrong.put_u64(f64::NAN.to_bits());
    malformed(part(&[(index.as_str(), wrong)], 1).err(), "statistics malformed");
    drop(a);
}

/// Verifies: [DESIGN] RULES.md D1578 (MC/DC). A member running a part
/// whose statement's statistics of an index were carried to it weighs by
/// those of that index, its own of any other, and none of an index it has
/// no statistics of. A part carrying none leaves its own.
#[test]
fn a_member_weighs_by_the_statistics_carried() {
    let (_db, a) = database();
    let (st, _, index, _) = ranked(&a);
    let own = Arc::clone(st.index_of(&index).unwrap()).ranked().unwrap().ranking_statistics().unwrap().expect("its own");
    let sent = Shipped::read(&mut crate::bytes::Reader::new(&statistics(), "test")).unwrap();
    let carried = Db::of(st.state()).shipping(Arc::new([(index.clone(), Arc::new(sent))].into_iter().collect()));
    let weighed = carried.as_shipped(&index, Some(Arc::clone(&own))).expect("statistics");
    assert_eq!(weighed.corpus().documents, 4, "those carried");
    let other = carried.as_shipped("OTHER", Some(Arc::clone(&own))).expect("statistics");
    assert_eq!(other.corpus().documents, 400, "its own of another index");
    assert!(carried.as_shipped(&index, None).is_none(), "none of an index it has none of");
    let none = Db::of(st.state()).shipping(Arc::new(std::collections::BTreeMap::new()));
    assert_eq!(none.as_shipped(&index, Some(own)).expect("statistics").corpus().documents, 400, "none carried");
}

/// Verifies: [DESIGN] RULES.md D3080, D1578. Every part of one statement
/// weighs by the statistics the statement took first: a part read by
/// another runner here, as on another thread, and the part sent to a
/// member, though the index took in a hundred documents more after the
/// first part read its statistics and a snapshot taken now counts them.
/// It failed without the fix, as each part took a snapshot of its own and
/// the bytes another, both counting the documents added.
#[test]
fn every_part_of_a_statement_weighs_by_the_statistics_it_took_first() {
    let (_db, a) = database();
    let (st, nearest, index, _) = ranked(&a);
    let first = Runner::new(&st, NO_TRANSACTION).ranking_statistics(&index).unwrap().expect("the first part's");
    assert_eq!(first.corpus().documents, 400);
    let more: Vec<String> = (400_u32..500).map(|k| format!("({k}, 'row{k} grove2 grove5 birch', 0)")).collect();
    a.run(&format!("INSERT INTO F VALUES {}", more.join(", "))).unwrap();
    a.commit().unwrap();
    let now = Arc::clone(st.index_of(&index).unwrap()).ranked().unwrap().ranking_statistics().unwrap().expect("a snapshot now");
    assert_eq!(now.corpus().documents, 500, "the index took them in");
    let other = Runner::new(&st, NO_TRANSACTION).ranking_statistics(&index).unwrap().expect("another part's");
    assert_eq!(other.corpus(), first.corpus(), "another part here");
    let part = decode(&encode(&nearest, &st, &[]).expect("Rank's read goes"), &st).unwrap();
    let sent = part.shipped.get(&index).expect("its index's statistics");
    assert_eq!(sent.corpus, first.corpus(), "the part a member is sent");
    for term in ["grove2", "grove5"] {
        assert_eq!(sent.terms.get(term).copied(), Some(first.term(term).unwrap()), "{term}");
    }
}
