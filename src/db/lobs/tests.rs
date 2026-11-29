//! Unit tests of a session's locators and of values made a piece at a
//! time (RULES.md D79, R-TEST-1).

use std::sync::Arc;

use super::writing::{Appender, resolved};
use super::{Entry, Locators};
use crate::error::Code;
use crate::memory::MemoryBudget;
use crate::spill::{TempLobStore, WorkAreas};
use crate::value::Value;
use crate::value::lob::{CHUNK_OCTETS, Lob, LobKind};

/// A temporary store of its own.
fn store() -> TempLobStore {
    TempLobStore::new(Arc::new(WorkAreas::new(MemoryBudget::new(64 << 20))))
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §4.37.5] Each locator is new
/// and never 0. A commit ends every one but a held one, and a rollback ends
/// every one.
#[test]
fn locators_end_with_their_transaction_unless_held() {
    let mut locators = Locators::default();
    let a = locators.assign(Entry::Value { lob: Lob::of_text("a"), holdable: false }).unwrap();
    let b = locators.assign(Entry::Value { lob: Lob::of_text("b"), holdable: true }).unwrap();
    assert!(a != 0 && b != 0 && a != b);
    locators.ended(true);
    assert!(locators.value(a).is_err(), "not held: ended by the commit");
    assert_eq!(locators.value(b).unwrap().inline(), Some(&b"b"[..]), "held past the commit");
    locators.ended(false);
    assert_eq!(locators.value(b).err().map(|e| e.sqlstate().as_str().to_owned()), Some("0F001".to_owned()), "a rollback ends a held one");
}

/// Verifies: [DESIGN] RULES.md D79, D392. A character large object made in
/// pieces, with characters split between them, longer than a chunk, reads
/// back as given. A piece not UTF-8 is refused by its Append (SQLSTATE
/// 22021), and so is every later Append and the value. One ending within a
/// character is refused as it is made whole. A binary one takes any octets.
#[test]
fn a_value_is_made_a_piece_at_a_time() {
    let temp = store();
    let text: String = (0..CHUNK_OCTETS).map(|i| if i % 3 == 0 { '€' } else { 'q' }).collect();
    let mut appender = Appender::new(LobKind::Character);
    for piece in text.as_bytes().chunks(65_537) {
        appender.append(piece, &temp).unwrap();
    }
    let lob = appender.finish().unwrap();
    assert_eq!(lob.octets(), u64::try_from(text.len()).unwrap());
    assert_eq!(lob.chars(), u64::try_from(text.chars().count()).unwrap());
    assert_eq!(lob.reader().read(0, lob.octets()).unwrap(), text.as_bytes());
    let state = |e: crate::error::SqlError| (e.code, e.sqlstate().as_str().to_owned());
    let refused = (Code::Data, "22021".to_owned());
    let mut bad = Appender::new(LobKind::Character);
    bad.append(b"ok", &temp).unwrap();
    assert_eq!(state(bad.append(&[0xFF, 0xFE], &temp).unwrap_err()), refused);
    assert_eq!(state(bad.append(b"more", &temp).unwrap_err()), refused, "every Append after");
    assert_eq!(state(bad.finish().unwrap_err()), refused, "and the value");
    let mut cut = Appender::new(LobKind::Character);
    cut.append(&[b'a', 0xE2, 0x82], &temp).unwrap();
    assert_eq!(state(cut.finish().unwrap_err()), refused, "ends within a character");
    let mut octets = Appender::new(LobKind::Binary);
    octets.append(&[0xFF, 0, 0xFE], &temp).unwrap();
    assert_eq!(octets.finish().unwrap().inline(), Some(&[0xFF, 0, 0xFE][..]));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §4.37.5] A large object sent by
/// its locator is the value it names, in an array or a row too. A value held
/// otherwise is left as it is.
#[test]
fn values_sent_by_locators_are_found() {
    let found = Lob::of_text("found");
    let sent = Value::Row(
        vec![Value::Array(vec![Value::Lob(Lob::of_locator(LobKind::Character, 7, (5, 5)))].into()), Value::Lob(Lob::of_text("kept"))]
            .into(),
    );
    let got = resolved(&sent, &mut |l| if l == 7 { Ok(found.clone()) } else { Err(super::invalid(l)) }).unwrap();
    let Value::Row(fields) = got else { panic!() };
    let [Value::Array(items), Value::Lob(kept)] = &*fields else { panic!() };
    let [Value::Lob(l)] = &**items else { panic!() };
    assert_eq!((l.inline(), kept.inline()), (Some(&b"found"[..]), Some(&b"kept"[..])));
}

/// Verifies: [DESIGN] RULES.md D79. A regression test. Once every locator
/// is in use, another is refused with SQLCODE -918 instead of searched for
/// without end. One freed is given again.
#[test]
fn a_locator_past_the_last_free_one_is_refused() {
    let mut locators = Locators::default();
    let entry = || Entry::Value { lob: Lob::of_text("a"), holdable: false };
    let a = locators.assign_within(entry(), 2).unwrap();
    let b = locators.assign_within(entry(), 2).unwrap();
    assert_eq!((a, b), (1, 2));
    assert_eq!(locators.assign_within(entry(), 2).unwrap_err().code, Code::Resources);
    locators.ended(false);
    assert_eq!(locators.assign_within(entry(), 2).unwrap(), 1, "the search wraps to a free one");
}
