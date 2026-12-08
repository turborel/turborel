use super::*;
use crate::error::{Code, SqlState};
use crate::value::{Decimal, Value};

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// `message` written, read back and written again, which must give the
/// same bytes, as values compare by no equality of their own.
fn again(message: &Message) -> (Vec<u8>, Message) {
    let bytes = message.encode();
    let back = Message::decode(&bytes, &TypeRegistry::builtin()).unwrap();
    (bytes, back)
}

/// Verifies: [EXTENSION] RULES.md D3788. An open reads back as it was
/// written at each isolation level, with and without a role.
#[test]
fn an_open_reads_back_at_every_isolation_level() {
    let levels =
        [IsolationLevel::ReadUncommitted, IsolationLevel::ReadCommitted, IsolationLevel::RepeatableRead, IsolationLevel::Serializable];
    for (level, role) in levels.into_iter().zip([Some("CLERK".to_owned()), None, None, Some("R".to_owned())]) {
        let open = Open { name: vec![9, 0, 1], auth: "ALICE".into(), role, level, seen: 1 << 40 };
        let (_, back) = again(&Message::Open(open.clone()));
        let Message::Open(read) = back else { panic!("not an open") };
        assert_eq!(read, open);
    }
}

fn table() -> QualifiedName {
    QualifiedName { auth: "APP".into(), ident: "T".into() }
}

/// Verifies: [EXTENSION] RULES.md D3788. Every other message of a branch
/// reads back as it was written: a scan of an interval, a get of keys, a
/// write of each change by key and by row id, the marks and ends, the
/// savepoints and a rollback to one, rows, counts, a prepare time, a
/// failure whose code, SQLSTATE and message survive, a fetch of row ids,
/// an away with and without an end to the keys it names, an outcome asked
/// and each decision, a definition and its answer, and (RULES.md D4250,
/// D4251) a prepare naming the transaction's ranges, a fellow's question
/// and a refusal.
#[test]
fn every_message_of_a_branch_reads_back_as_written() {
    let key = vec![int(7)];
    let row = vec![int(7), Value::Char("x".into()), Value::Null];
    let changes = vec![
        Change::Insert(row.clone()),
        Change::Update(key.clone(), row.clone()),
        Change::Delete(key.clone()),
        Change::UpdateId(1 << 54, row.clone()),
        Change::DeleteId(3),
        Change::InsertId(1 << 54 | 2, row.clone()),
    ];
    let refused = SqlError::new(Code::Constraint, "a second key").with_state(SqlState::INTEGRITY_CONSTRAINT_VIOLATION);
    let all = [
        Message::Scan(Scan { tag: 1 << 40 | 3, keys: Interval { low: vec![1], high: None }, fragment: vec![1, 2, 3], told: vec![4] }),
        Message::Get(table(), vec![key, vec![int(8)]]),
        Message::Write(table(), changes),
        Message::Mark,
        Message::Undo,
        Message::Savepoints(vec![3, 5]),
        Message::RollbackTo(5),
        Message::Prepare(5, vec![2, u64::MAX]),
        Message::Prepare(0, vec![]),
        Message::AskPrepared(vec![0, 0, 0, 0, 0, 0, 0, 1, 9], 2),
        Message::AskLearned(vec![0, 0, 0, 0, 0, 0, 0, 1, 9]),
        Message::Refused,
        Message::Commit(0),
        Message::Commit(u64::MAX),
        Message::Abort,
        Message::Opened,
        Message::Rows(vec![row.clone(), vec![int(1)]]),
        Message::Done(3),
        Message::Prepared(17),
        Message::Failed(refused),
        Message::Fetch(table(), vec![1, u64::MAX]),
        Message::Away(2, 5, Interval { low: vec![0, 1], high: Some(vec![9]) }),
        Message::Away(0, 0, Interval::every()),
        Message::Outcome(vec![0, 0, 0, 0, 0, 0, 0, 1, 9], 3),
        Message::Decided(Decision::Committed(u64::MAX)),
        Message::Decided(Decision::Aborted),
        Message::Decided(Decision::Undecided),
    ];
    for message in &all {
        let (bytes, back) = again(message);
        assert_eq!(back.encode(), bytes, "{message:?}");
    }
    let failure = all.iter().find(|m| matches!(m, Message::Failed(_))).unwrap();
    let Message::Failed(failed) = again(failure).1 else { panic!("not a failure") };
    assert_eq!(
        (failed.code, failed.state, failed.msg.as_str()),
        (Code::Constraint, Some(SqlState::INTEGRITY_CONSTRAINT_VIOLATION), "a second key")
    );
}

/// Verifies: [EXTENSION] RULES.md D3785, D3787. A match of columns'
/// values in keys, a match of no column, and the values of a sequence
/// generator asked read back as they were written.
#[test]
fn a_match_and_a_next_read_back_as_written() {
    let keys = Interval { low: vec![2], high: Some(vec![3]) };
    let values = vec![int(7), Value::Null];
    let all = [
        Message::Match(Matched { table: table(), keys, columns: vec![1, 0], values }),
        Message::Match(Matched { table: table(), keys: Interval::every(), columns: Vec::new(), values: Vec::new() }),
        Message::Next(table(), 32),
    ];
    for message in &all {
        let (bytes, back) = again(message);
        assert_eq!(back.encode(), bytes, "{message:?}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3786. A definition sent to a branch,
/// with its span tags or none, in a transaction or alone, and its answer
/// read back as written; a definition marked 2 is refused as malformed,
/// SQLCODE -919.
#[test]
fn a_definition_and_its_answer_read_back_as_written() {
    let tags = vec![(table(), 1_u64 << 40_u32)];
    let all = [
        Message::Define(Define { sql: "CREATE TABLE T (K INTEGER)".into(), schema: "APP".into(), tags, alone: false }),
        Message::Define(Define { sql: String::new(), schema: String::new(), tags: Vec::new(), alone: true }),
        Message::Defined(0, 3, 4),
    ];
    for message in &all {
        let (bytes, back) = again(message);
        assert_eq!(back.encode(), bytes, "{message:?}");
    }
    let mut marked = all[1].encode();
    let at = marked.len() - 5;
    marked[at] = 2;
    assert_eq!(Message::decode(&marked, &TypeRegistry::builtin()).unwrap_err().code, Code::Connection);
}

/// Verifies: [EXTENSION] RULES.md D3788. A kind no message has, an
/// isolation level past 4, a change of kind 7, an away whose end is marked
/// 2 and a decision marked 4 are refused as malformed, SQLCODE -919.
#[test]
fn a_malformed_message_is_refused() {
    let mut bad_level =
        Message::Open(Open { name: Vec::new(), auth: "A".into(), role: None, level: IsolationLevel::Serializable, seen: 0 }).encode();
    let level_at = bad_level.len() - 9;
    bad_level[level_at] = 5;
    let mut bad_change = Message::Write(table(), vec![Change::Delete(vec![int(7)])]).encode();
    let kind_at = 1 + 4 + 3 + 4 + 1 + 4;
    assert_eq!(bad_change[kind_at], 3, "the change's kind");
    bad_change[kind_at] = 7;
    let mut bad_away = Message::Away(1, 3, Interval::every()).encode();
    *bad_away.last_mut().unwrap() = 2;
    let bad_decided = vec![DECIDED, 4];
    for bad in [vec![19_u8], bad_level, bad_change, bad_away, bad_decided] {
        let malformed = Message::decode(&bad, &TypeRegistry::builtin()).unwrap_err();
        assert_eq!(malformed.code, Code::Connection, "{bad:?}: {malformed}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3789. Every message of a hand-off
/// reads back as it was written: a branch begun, the bounds asked and
/// set, a catalog given, the bounds lock closed and opened, a neighbour
/// renamed, keys given, and a handed answer with bytes and with none. A
/// hand-off marked past its last is refused as malformed, SQLCODE -919.
#[test]
fn every_message_of_a_hand_off_reads_back_as_written() {
    let open = Open { name: vec![1, 2], auth: "OPS".into(), role: None, level: IsolationLevel::ReadCommitted, seen: 9 };
    let bounds = crate::span::Bounds::serving(2, Interval { low: vec![5], high: Some(vec![9]) }, (1, 3));
    let handing = crate::span::Bounds { handing: Some(Interval { low: vec![7], high: None }), ..bounds.clone() };
    let all = [
        Hand::Begin(open),
        Hand::Bounds,
        Hand::Set(bounds),
        Hand::Set(handing),
        Hand::Adopt(vec![0, 1, 2]),
        Hand::Close(u64::MAX),
        Hand::Open,
        Hand::Neighbour(1, 4),
        Hand::Give(3, Interval::every()),
        Hand::Catalog,
    ];
    for hand in all {
        let (bytes, back) = again(&Message::Hand(hand.clone()));
        let Message::Hand(read) = back else { panic!("not a hand-off: {bytes:?}") };
        assert_eq!(read, hand);
    }
    for bytes in [Vec::new(), vec![3, 4]] {
        let Message::Handed(read) = again(&Message::Handed(bytes.clone())).1 else { panic!("not handed") };
        assert_eq!(read, bytes);
    }
    let malformed = Message::decode(&[HAND, 10], &TypeRegistry::builtin()).unwrap_err();
    assert_eq!(malformed.code, Code::Connection);
}

/// Verifies: [EXTENSION] RULES.md D3788. A rows message a branch builds a
/// row at a time reads back whole, its count little-endian as every
/// integer of the link is: 300 rows, past what one octet counts, come
/// back as 300, each as it was pushed, and an empty one as none.
#[test]
fn rows_built_a_row_at_a_time_read_back_whole() {
    let mut out = RowsOut::default();
    for n in 0..300 {
        out.push(&vec![int(n), Value::Null]);
    }
    assert_eq!(out.size().1, 300);
    let Message::Rows(rows) = Message::decode(&out.finished(), &TypeRegistry::builtin()).unwrap() else { panic!("rows") };
    assert_eq!(rows.len(), 300);
    for (n, row) in rows.iter().enumerate() {
        assert_eq!(row.first().map(ToString::to_string), Some(n.to_string()));
    }
    let Message::Rows(none) = Message::decode(&RowsOut::default().finished(), &TypeRegistry::builtin()).unwrap() else { panic!("rows") };
    assert!(none.is_empty());
}
