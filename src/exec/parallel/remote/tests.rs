//! Unit tests of where a spread part's morsels are read, a member's
//! failures having them read here (RULES.md D1519, R-TEST-1).

use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use super::{ASKING, Fed, GONE, OPENED, Remote, Shared, Slot};
use crate::error::{Code, SqlError};
use crate::parts::wire::Message;
use crate::parts::{Member, PartLink};
use crate::txn::Stop;
use crate::value::Value;
use crate::value::types::TypeRegistry;

/// A part of `slots`, its members answered `answers`, its statement
/// stopped by `stop`.
fn part(slots: Vec<Slot>, answers: &[u8], stop: Option<Arc<Stop>>) -> Remote {
    let fed = answers
        .iter()
        .enumerate()
        .map(|(i, &a)| Fed {
            member: Member { id: u32::try_from(i).unwrap(), threads: None },
            link: Mutex::new(None),
            answer: AtomicU8::new(a),
        })
        .collect();
    let shared = Shared {
        slots: Mutex::new(slots),
        landed: Condvar::new(),
        fed,
        stop,
        notes: None,
        ended: AtomicBool::new(false),
        types: TypeRegistry::default(),
        watch: crate::physical::Watch::default(),
    };
    Remote { shared: Arc::new(shared), watch: crate::physical::Watch::default(), clocks: Arc::default() }
}

/// What each slot of `remote` is, by a letter.
fn places(remote: &Remote) -> String {
    remote
        .shared
        .slots()
        .iter()
        .map(|s| match s {
            Slot::Here => 'h',
            Slot::Asked(_) => 'a',
            Slot::Started(..) => 's',
            Slot::Landed(..) => 'l',
            Slot::Lost => 'x',
            Slot::Taken => 't',
        })
        .collect()
}

/// A row of one integer.
fn row(n: i64) -> Vec<Value> {
    vec![Value::Exact(crate::value::Decimal::new(i128::from(n), 0))]
}

/// Verifies: [EXTENSION] RULES.md D1519, D1580 (MC/DC). A morsel a member
/// ends lands, given here whole, only if the member ending it is the one
/// that began it and it did not fail it. Member 0 ending its morsel 0 lands
/// it, with the tally it told.
/// Ending it failed loses it, read here, so the failure decides. Member 0
/// ending member 1's morsel 1 leaves it as it was, so the member decides.
#[test]
fn a_morsel_lands_only_ended_unfailed_by_the_member_that_began_it() {
    let remote =
        part(vec![Slot::Started(0, vec![row(1)]), Slot::Started(0, Vec::new()), Slot::Started(1, Vec::new())], &[OPENED, OPENED], None);
    let shared = &remote.shared;
    let tally = crate::storage::Tally { held: 3, taken: 1 };
    assert!(shared.heard(0, Message::Done(0, vec![1], Some(tally), None)));
    assert!(shared.heard(0, Message::Done(1, vec![1], None, Some(SqlError::new(Code::Io, "[DESIGN] a failed read")))));
    assert!(shared.heard(0, Message::Done(2, vec![1], None, None)));
    assert_eq!(places(&remote), "lxs");
    let slots = remote.shared.slots();
    assert!(matches!(slots.first(), Some(Slot::Landed(0, _, _, Some(t))) if *t == tally), "landed with the tally its member told");
    drop(slots);
    assert!(!shared.heard(0, Message::Declined("[DESIGN] not as asked".into())), "a part declined ends its feed");
}

/// Verifies: [EXTENSION] RULES.md D1514, D1519 (MC/DC). A thread here
/// waits for a morsel placed on a member only if the member opened the
/// part. Placed on member 0, which opened it, the morsel is waited for
/// until the statement is canceled. Placed on member 1, gone, it is read
/// here, so the member's answer decides. A morsel lost is read here and
/// one landed is taken.
#[test]
fn a_morsel_is_waited_for_only_while_its_member_has_the_part_open() {
    let stop = Arc::new(Stop::default());
    // A statement runs in the window, as one canceled is.
    let running = Arc::clone(&stop);
    let _window = running.window();
    stop.cancel();
    let tally = crate::storage::Tally { held: 9, taken: 4 };
    let slots = vec![Slot::Asked(0), Slot::Asked(1), Slot::Lost, Slot::Landed(0, vec![row(7)], vec![1], Some(tally)), Slot::Asked(2)];
    let remote = part(slots, &[OPENED, GONE, ASKING], Some(stop));
    assert_eq!(remote.take(0).err().map(|e| e.code), Some(Code::Cancelled), "waited for, as member 0 has it open");
    assert!(remote.take(1).unwrap().is_none(), "read here, as member 1 is gone");
    assert!(remote.take(2).unwrap().is_none(), "lost, read here");
    let (rows, counts, told, _) = remote.take(3).unwrap().unwrap();
    assert_eq!((rows.len(), counts, told), (1, vec![1], Some(tally)), "landed, taken with its tally");
    assert!(remote.take(4).unwrap().is_none(), "read here, as member 2 has not opened it");
    assert_eq!(places(&remote), "ahhth");
}

/// Verifies: [EXTENSION] RULES.md D1519. A member lost has every morsel
/// placed on it and not yet given whole read here, asked or begun, and no
/// other member's or landed morsel.
#[test]
fn a_member_lost_has_its_morsels_not_given_read_here() {
    let slots =
        vec![Slot::Asked(0), Slot::Started(0, vec![row(1)]), Slot::Landed(0, Vec::new(), Vec::new(), None), Slot::Asked(1), Slot::Here];
    let remote = part(slots, &[OPENED, OPENED], None);
    remote.shared.lose(0);
    assert_eq!(places(&remote), "xxlah");
}

/// A spreader whose every member refuses its link, as one unreachable or
/// still being opened again does.
struct Refusing;

impl crate::parts::Spreader for Refusing {
    fn members(&self) -> Vec<Member> {
        vec![Member { id: 0, threads: None }]
    }

    fn open(&self, _: Member) -> crate::error::Result<Box<dyn PartLink>> {
        Err(SqlError::new(Code::Connection, "[DESIGN] the member refuses the link"))
    }
}

/// Verifies: [EXTENSION] RULES.md D1519. A member that refuses a part's
/// link has every morsel placed on it read here, and the part goes on
/// without an error. No other member's morsel moves.
#[test]
fn a_member_refusing_its_link_has_its_morsels_read_here() {
    let slots = vec![Slot::Asked(0), Slot::Started(0, vec![row(1)]), Slot::Asked(1), Slot::Here];
    let remote = part(slots, &[ASKING, OPENED], None);
    let open = crate::parts::wire::Open {
        snapshot: 1,
        position: 1,
        auth: "Y".into(),
        role: None,
        workers: 1,
        morsels: vec![0, 1],
        fragment: Vec::new(),
    };
    super::feed::feed(&remote.shared, 0, &Refusing, open);
    assert_eq!(places(&remote), "xxah");
    assert!(remote.take(0).unwrap().is_none(), "read here");
    assert!(remote.take(1).unwrap().is_none(), "read here, though begun");
}

/// A link that keeps what is sent on it and takes in nothing.
#[derive(Default)]
struct Kept(Mutex<Vec<Vec<u8>>>);

impl PartLink for Kept {
    fn send(&self, message: Vec<u8>) -> crate::error::Result<()> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(message);
        Ok(())
    }

    fn recv(&self, _: Duration) -> crate::error::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

/// The morsels released on `kept`, in the order they were.
fn released(kept: &Kept) -> Vec<u32> {
    kept.0.lock().unwrap().iter().filter_map(|m| if let Ok(Message::Release(n)) = Message::decode(m) { Some(n) } else { None }).collect()
}

/// Verifies: [EXTENSION] RULES.md D1514, D1519. A morsel its member ends
/// failed is released to it as that is heard, as it is to be read here,
/// so the member's run goes on past it. One it ends whole is released
/// only as it is taken. Without the release a member of one thread whose
/// first two morsels failed waited for releases while this node waited
/// for its third, and the part never ended.
#[test]
fn a_morsel_its_member_failed_is_released_as_that_is_heard() {
    let remote = part(vec![Slot::Started(0, Vec::new()), Slot::Started(0, vec![row(2)])], &[OPENED], None);
    let kept = Arc::new(Kept::default());
    let link: Arc<dyn PartLink> = Arc::<Kept>::clone(&kept);
    *remote.shared.fed.first().unwrap().link.lock().unwrap() = Some(link);
    let failed = SqlError::new(Code::Io, "[DESIGN] a failed read");
    assert!(remote.shared.heard(0, Message::Done(0, Vec::new(), None, Some(failed))));
    assert!(remote.shared.heard(0, Message::Done(1, vec![1], None, None)));
    assert_eq!(released(&kept), [0], "the failed morsel released as heard, the whole one not yet");
    assert!(remote.take(0).unwrap().is_none(), "the failed morsel read here");
    assert!(remote.take(1).unwrap().is_some(), "the whole morsel taken");
    assert_eq!(released(&kept), [0, 1], "each released once");
}

/// Verifies: [EXTENSION] RULES.md D1514, D1519. The other ways a morsel
/// ends without its rows taken release nothing, as none needs it. A member
/// lost has its morsels read here and is told nothing, its link being
/// gone. A part dropped mid-read, as its statement is canceled or its
/// cursor closed, lets go of every member's link, which ends the member's
/// run however far its releases got.
#[test]
fn a_member_lost_or_a_part_dropped_ends_the_members_run_with_no_release() {
    let remote = part(vec![Slot::Started(0, Vec::new()), Slot::Asked(0), Slot::Asked(1)], &[OPENED, OPENED], None);
    let (lost, open) = (Arc::new(Kept::default()), Arc::new(Kept::default()));
    for (fed, kept) in remote.shared.fed.iter().zip([&lost, &open]) {
        let link: Arc<dyn PartLink> = Arc::<Kept>::clone(kept);
        *fed.link.lock().unwrap() = Some(link);
    }
    remote.shared.lose(0);
    assert!(remote.take(0).unwrap().is_none() && remote.take(1).unwrap().is_none(), "read here");
    assert!(released(&lost).is_empty(), "a member lost is told nothing");
    drop(remote);
    assert_eq!((Arc::strong_count(&lost), Arc::strong_count(&open)), (1, 1), "every link let go");
    assert!(released(&open).is_empty(), "the part dropped releases nothing");
}
