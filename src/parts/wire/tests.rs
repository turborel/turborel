use super::*;
use crate::value::types::TypeRegistry;
use crate::value::{Decimal, Value};

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// Verifies: [EXTENSION] RULES.md D1515, D1580. Every message of a part reads back
/// as it was written, an open with and without a role, rows of several
/// values, and a done with counts, with a tally and with an error, whose
/// code, SQLSTATE, rule and message survive. A tally's flag past 1 is
/// refused.
#[test]
fn every_message_of_a_part_reads_back_as_written() {
    let open = Open {
        snapshot: 77,
        position: 4096,
        auth: "ALICE".into(),
        role: Some("CLERK".into()),
        workers: 3,
        morsels: vec![0, 4, 9],
        fragment: vec![1, 2, 3],
    };
    let Message::Open(back) = Message::decode(&Message::Open(open.clone()).encode()).unwrap() else { panic!("not an open") };
    assert_eq!(back, open);
    let plain = Open { role: None, ..open };
    let Message::Open(read) = Message::decode(&Message::Open(plain.clone()).encode()).unwrap() else { panic!("not an open") };
    assert_eq!(read, plain);
    let rows = vec![vec![int(1), Value::Null], vec![int(2), Value::Bool(true)]];
    let Message::Rows(at, given) = Message::decode(&Message::Rows(5, rows.clone()).encode()).unwrap() else { panic!("not rows") };
    assert_eq!((at, given.len()), (5, 2));
    assert_eq!(format!("{given:?}"), format!("{rows:?}"));
    let failed = SqlError::new(Code::Data, "[ISO/IEC 9075-2:2023 §6.29 GR4] division by zero").with_state(SqlState::DIVISION_BY_ZERO);
    let Message::Done(done, counts, None, Some(e)) =
        Message::decode(&Message::Done(2, vec![10, 3], None, Some(failed.clone())).encode()).unwrap()
    else {
        panic!("not a failed done")
    };
    assert_eq!((done, counts), (2, vec![10, 3]));
    assert_eq!((e.code, e.msg.as_str(), e.rule(), e.state), (failed.code, failed.msg.as_str(), failed.rule(), failed.state));
    for each in [
        Message::Release(3),
        Message::Opened(4),
        Message::Started(8),
        Message::Declined("behind".into()),
        Message::Done(1, vec![], None, None),
    ] {
        assert_eq!(format!("{:?}", Message::decode(&each.encode()).unwrap()), format!("{each:?}"));
    }
    // [DESIGN] A morsel of a nearest read in rounds tells its tally beside
    // its counts, which stay as they were (RULES.md D1580, D378).
    let tally = Tally { held: u64::MAX, taken: 7 };
    let Message::Done(tallied_at, tallied_counts, Some(told), None) =
        Message::decode(&Message::Done(9, vec![4], Some(tally), None).encode()).unwrap()
    else {
        panic!("not a tallied done")
    };
    assert_eq!((tallied_at, tallied_counts, told), (9, vec![4], tally));
    let mut flagged = Message::Done(9, vec![], Some(tally), None).encode();
    // The tally's flag follows the kind, the morsel and the count of none.
    if let Some(flag) = flagged.get_mut(9) {
        *flag = 2;
    }
    assert_eq!(Message::decode(&flagged).unwrap_err().code, Code::Connection, "a tally's flag past 1 is refused");
}

/// Verifies: [EXTENSION] RULES.md D1515, D1519. The error a read raises,
/// as a member's morsel raises it, reads back from its done message whole,
/// its code, message, rule, SQLSTATE and all, so the asking node fails
/// with the error read alone.
#[test]
fn the_error_a_read_raises_reads_back_whole() {
    let db = crate::db::Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL, V INTEGER)").unwrap();
    let a = db.session("A");
    a.run("INSERT INTO T VALUES (1, 0), (2, 1)").unwrap();
    let raised = a.open_cursor("SELECT K / V FROM T").and_then(|mut c| {
        while c.fetch()?.is_some() {}
        Ok(())
    });
    let raised = raised.expect_err("division by zero");
    let Message::Done(_, _, None, Some(back)) = Message::decode(&Message::Done(0, vec![], None, Some(raised.clone())).encode()).unwrap()
    else {
        panic!("not a failed done")
    };
    assert_eq!(format!("{back:?}"), format!("{raised:?}"));
}

/// Verifies: [DESIGN] RULES.md D1515. A message of no kind, cut short, with
/// bytes left over, or naming no error's SQLCODE is refused as a malformed
/// message received, SQLCODE -919, never read as another.
#[test]
fn a_malformed_message_of_a_part_is_refused() {
    let whole = Message::Rows(1, vec![vec![int(7)]]).encode();
    let mut longer = whole.clone();
    longer.push(0);
    let mut unknown = Message::Done(1, vec![], None, Some(SqlError::new(Code::Api, "x"))).encode();
    let at = unknown.len() - 4 * 3 - 1 - 4;
    unknown[at..at + 4].copy_from_slice(&7u32.to_le_bytes());
    for bad in [vec![99], whole[..whole.len() - 1].to_vec(), longer, unknown, vec![]] {
        assert_eq!(Message::decode(&bad).unwrap_err().code, Code::Connection, "{bad:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D1515. Every code is listed once, in its
/// place, so a member's error reads back with the code it was raised with.
#[test]
fn every_code_is_listed_once() {
    for (i, c) in CODES.into_iter().enumerate() {
        assert_eq!(listed(c), i);
        assert_eq!(code_of(SqlError::new(c, String::new()).sqlcode()), Some(c));
    }
}

/// Verifies: [EXTENSION] RULES.md D1515, D1608. Rows holding a VECTOR of
/// 768 dimensions, as long as a vector kept out of line, read back as
/// written given the database's kinds of type, and are refused without
/// them, as no kind beyond the standard is known.
#[test]
fn rows_of_vectors_read_back_given_their_kinds() {
    let vector =
        crate::vector::Vector::dense(crate::vector::Element::Float32, (0..768_u16).map(f64::from).collect()).unwrap().value().unwrap();
    let bytes = Message::Rows(3, vec![vec![int(1), vector.clone()], vec![int(2), Value::Null]]).encode();
    let Message::Rows(at, given) = Message::decode_with(&bytes, &TypeRegistry::builtin()).unwrap() else { panic!("not rows") };
    assert_eq!(at, 3);
    assert_eq!(format!("{given:?}"), format!("{:?}", vec![vec![int(1), vector], vec![int(2), Value::Null]]));
    assert!(Message::decode(&bytes).is_err());
}
